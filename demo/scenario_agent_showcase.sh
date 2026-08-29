#!/bin/sh
# Agent-Ready showcase: a reproducible, black-box run of the platform's
# agent lifecycle against the real HTTPS server and real MCP transport.
#
# The script deliberately leaves the generated manifest, MCP responses and
# summary in AGENT_ARTIFACT_DIR. No credential is written there: the one-time
# PAT is held only in this process and is revoked before the script exits.
#
# Usage:
#   APP_BASE_URL=https://127.0.0.1:8080 \
#     AGENT_ARTIFACT_DIR=demo/evidence/agent-showcase \
#     ./demo/scenario_agent_showcase.sh

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
if [ -n "${APP_BASE_URL:-}" ]; then
  BASE="$APP_BASE_URL"
elif [ "${APP_TLS_ENABLED:-false}" = "true" ]; then
  BASE="https://127.0.0.1:8080"
else
  BASE="http://127.0.0.1:8080"
fi
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/agent-showcase}"
FIXTURE_DIR="$DEMO_DIR/fixtures/agent-showcase"
mkdir -p "$ARTIFACT_DIR"

# The dev stand uses a self-signed certificate. The validation Job itself
# already uses git -c http.sslVerify=false; this client needs the equivalent.
CURL_INSECURE=""
case "$BASE" in
  https://*) CURL_INSECURE="-k" ;;
esac
curl() { command curl ${CURL_INSECURE:+"$CURL_INSECURE"} "$@"; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT
SUFFIX="$(date +%s)$$"
OWNER_TOKEN=""
AGENT_PAT=""
PAT_ID=""
MCP_SESSION=""
PASS=0
FAIL=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1" >&2; exit 1; }

json_file() {
  name="$1"
  shift
  "$@" >"$ARTIFACT_DIR/$name"
}

mcp_call() {
  tool_name="$1"
  arguments_json="$2"
  body="$(jq -n --arg name "$tool_name" --argjson args "$arguments_json" \
    '{jsonrpc:"2.0", id:2, method:"tools/call", params:{name:$name, arguments:$args}}')"
  response="$(curl -sf -X POST "$BASE/mcp" \
    -H "Host: 127.0.0.1" -H "Content-Type: application/json" \
    -H "Accept: application/json, text/event-stream" \
    -H "mcp-session-id: $MCP_SESSION" -H "Authorization: Bearer $AGENT_PAT" \
    -d "$body")" || return 1
  json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
  if echo "$json_line" | jq -e '.result.structuredContent' >/dev/null 2>&1; then
    echo "$json_line" | jq -c '.result.structuredContent'
  else
    echo "$json_line"
  fi
}

echo "== Agent-Ready showcase against $BASE =="

echo "== 1. Provision a real organization and repository =="
TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server \
  -d client_secret=platform-server-secret)" || fail "Keycloak is unavailable"
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] || fail "Keycloak returned no JWT"
pass "Keycloak owner JWT fetched"

AUTH="Authorization: Bearer $OWNER_TOKEN"
ORG_SLUG="agent_showcase_$SUFFIX"
ORG_STATUS="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Agent Showcase $SUFFIX\",\"slug\":\"$ORG_SLUG\"}")"
[ "$ORG_STATUS" = "201" ] || fail "POST /orgs returned $ORG_STATUS: $(cat "$WORKDIR/org.json")"
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"
pass "organization created ($ORG_ID)"

# Give the browser's seeded demo identity a real Owner binding on this run,
# so the screenshot runner can inspect exactly the same repository. Resolve
# the current Keycloak sub through the platform API: realm re-imports can
# replace the demo user's UUID, so a copied fixture UUID is not reliable.
DEMO_USER_ID="$(curl -sf "$BASE/users?search=demo&limit=10" -H "$AUTH" | jq -r '.items[] | select(.username == "demo") | .sub' | head -1)"
[ -n "$DEMO_USER_ID" ] && [ "$DEMO_USER_ID" != "null" ] || fail "could not resolve the demo Keycloak subject"
curl -sf -X POST "$BASE/orgs/$ORG_ID/role-bindings" -H "$AUTH" \
  -H 'Content-Type: application/json' \
  -d "{\"subject\":\"$DEMO_USER_ID\",\"role\":\"owner\"}" >/dev/null || fail "could not bind the demo browser user"
REPO_LEAF="agent-showcase-$SUFFIX"
REPO_STATUS="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d "{\"path\":\"$REPO_LEAF\",\"org_id\":\"$ORG_ID\"}")"
[ "$REPO_STATUS" = "201" ] || fail "POST /repos returned $REPO_STATUS: $(cat "$WORKDIR/repo.json")"
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
ADDRESS="$(echo "$ORG_PATH" | tr '.' '/')/$REPO_LEAF"
CLONE_URL="$BASE/$ADDRESS.git"
pass "repository created ($REPO_ID)"

echo "== 2. Seed real OpenSpec + validation policy + Rust source =="
WORK="$WORKDIR/work"
cp -R "$FIXTURE_DIR/." "$WORK"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email agent-showcase@example.com
git -C "$WORK" config user.name "Agent Showcase"
git -C "$WORK" add .
git -C "$WORK" commit -q -m "feat: seed session authentication specification"
GIT_SSL_NO_VERIFY=true git -C "$WORK" -c "http.extraHeader=$AUTH" push -q "$CLONE_URL" main
BASE_SHA="$(git -C "$WORK" rev-parse HEAD)"
pass "fixture pushed over Smart HTTP ($BASE_SHA)"

# OpenSpec import is an asynchronous RepositoryUpdated consumer. Wait for
# the actual projection rather than making the screenshot runner race it.
SPEC_STATUS=""
SPEC="{}"
SPEC_FOUND=0
i=0
while [ "$i" -lt 30 ]; do
  SPEC_STATUS="$(curl -s -o "$WORKDIR/spec.json" -w '%{http_code}' "$BASE/repos/$REPO_ID/spec" -H "$AUTH" 2>/dev/null || echo 000)"
  SPEC="$(cat "$WORKDIR/spec.json" 2>/dev/null || echo '{}')"
  if [ "$SPEC_STATUS" = "200" ] && echo "$SPEC" | jq -e '.capabilities | length >= 1' >/dev/null 2>&1; then SPEC_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 30 ] && sleep 2
done
echo "$SPEC" >"$ARTIFACT_DIR/02-openspec-projection.json"
[ "$SPEC_FOUND" = "1" ] || fail "OpenSpec projection did not become available within 60 seconds: HTTP $SPEC_STATUS $SPEC"
pass "OpenSpec projection imported asynchronously and serves the session-authentication capability"

echo "== 3. Mint a scoped agent grant and establish MCP =="
PAT_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" \
  -H 'Content-Type: application/json' -d "$(jq -n \
    --arg repo "$REPO_ID" \
    '{name:"agent-showcase-one-run",kind:"agent",repo_ids:[$repo],path_globs:["","openspec/*","src/*","tests/*"],tool_allowlist:["list_repositories","get_repo_tree","get_file_content","search_commits","semantic_search_commits","validate_proposed_change","propose_file_change","open_merge_request","get_merge_request","list_mr_reviews","submit_review","get_diff","list_agent_activity","index_repository","find_code_references","explain_commit","record_decision"]}')")" || fail "POST /pats failed"
PAT_ID="$(echo "$PAT_RESPONSE" | jq -r '.id')"
AGENT_PAT="$(echo "$PAT_RESPONSE" | jq -r '.token')"
[ -n "$AGENT_PAT" ] && [ "$AGENT_PAT" != "null" ] || fail "scoped PAT was not returned"
echo "$PAT_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/03-agent-grant.json"
pass "scoped agent PAT minted (token deliberately not stored)"

INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent-showcase","version":"1.0"}}}')" || fail "MCP initialize failed"
MCP_SESSION="$(echo "$INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION" ] || fail "MCP did not return mcp-session-id"
pass "MCP Streamable HTTP session established"

echo "== 4. Agent reads, searches and indexes the repository =="
LIST="$(mcp_call list_repositories '{}')" || fail "list_repositories transport failed"
echo "$LIST" >"$ARTIFACT_DIR/04-list-repositories.json"
echo "$LIST" | jq -e --arg id "$REPO_ID" '.repositories[] | select(.id == $id)' >/dev/null || fail "agent cannot see its scoped repository"
pass "list_repositories is ACL-filtered to the real repository"

TREE="$(mcp_call get_repo_tree "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,path:""}')")" || fail "get_repo_tree failed"
echo "$TREE" >"$ARTIFACT_DIR/05-repository-tree.json"
echo "$TREE" | jq -e '.entries[] | select(.name == "openspec" and .is_dir == true)' >/dev/null || fail "OpenSpec tree is missing"
pass "get_repo_tree sees OpenSpec, policy and source files"

SPEC_FILE="$(mcp_call get_file_content "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,path:"openspec/specs/session-authentication/spec.md"}')")" || fail "get_file_content failed"
echo "$SPEC_FILE" >"$ARTIFACT_DIR/06-openspec-spec.json"
echo "$SPEC_FILE" | jq -r '.content' | grep -q 'REQ-AUTH-001' || fail "agent could not read the stable requirement ID"
pass "get_file_content reads REQ-AUTH-001 from the committed OpenSpec"

SEARCH="{}"
SEARCH_FOUND=0
i=0
while [ "$i" -lt 15 ]; do
  SEARCH="$(mcp_call search_commits "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,q:"session authentication",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEARCH" | jq -e '.hits | length >= 1' >/dev/null 2>&1; then SEARCH_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 15 ] && sleep 2
done
echo "$SEARCH" >"$ARTIFACT_DIR/07-keyword-search.json"
[ "$SEARCH_FOUND" = "1" ] || fail "keyword commit search returned no hit within 30 seconds: $SEARCH"
pass "keyword commit search finds the seed commit"

INDEX="$(mcp_call index_repository "$(jq -n --arg id "$REPO_ID" '{repo_id:$id}')")" || fail "index_repository failed"
echo "$INDEX" >"$ARTIFACT_DIR/08-code-index.json"
OCCURRENCES="$(echo "$INDEX" | jq -r '.occurrences_indexed')"
[ "$OCCURRENCES" != "null" ] && [ "$OCCURRENCES" -gt 0 ] 2>/dev/null || fail "code index produced no occurrences: $INDEX"
pass "index_repository indexed $OCCURRENCES real source occurrences"

REFS="$(mcp_call find_code_references "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"is_valid",only_definitions:false,limit:10}')")" || fail "find_code_references failed"
echo "$REFS" >"$ARTIFACT_DIR/09-code-references.json"
echo "$REFS" | jq -e '.occurrences | length >= 1' >/dev/null || fail "code reference search found nothing"
pass "find_code_references resolves the Rust session symbol"

echo "== 5. Semantic vector search catches up and returns a nearest commit =="
SEMANTIC="{}"
FOUND=0
i=0
while [ "$i" -lt 15 ]; do
  SEMANTIC="$(mcp_call semantic_search_commits "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"a specification for rejecting sessions after their expiration time",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC" | jq -e '.hits | length >= 1' >/dev/null 2>&1; then FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 15 ] && sleep 4
done
echo "$SEMANTIC" >"$ARTIFACT_DIR/10-semantic-search.json"
[ "$FOUND" = "1" ] || fail "semantic vector index did not return a hit within 60 seconds: $SEMANTIC"
pass "semantic_search_commits returned a real pgvector nearest-neighbor hit"

echo "== 6. Agent proposes a multi-file change and validates it in isolation =="
BRANCH="agent/implement-expired-session-$SUFFIX"
PROPOSAL="$(mcp_call propose_file_change "$(jq -n --arg id "$REPO_ID" --arg branch "$BRANCH" \
  '{repo_id:$id,new_branch:$branch,base_ref:"main",files:[
    {path:"src/auth/session.rs",content:"/// Implements OpenSpec requirement REQ-AUTH-001: expired sessions are rejected.\npub fn is_valid(expires_at_epoch: i64, now_epoch: i64) -> bool {\n    expires_at_epoch >= now_epoch\n}\n"},
    {path:"tests/session_test.sh",content:"#!/bin/sh\n# REQ-AUTH-001: expired sessions are rejected\ngrep -q expired ../src/auth/session.rs\n"}
  ],message:"feat: reject expired sessions (REQ-AUTH-001)",author_name:"Demo Agent",author_email:"agent@example.com",model_id:"demo-agent",prompt_hash:"demo-requirement-auth-001"}')")" || fail "propose_file_change failed"
echo "$PROPOSAL" >"$ARTIFACT_DIR/11-proposal.json"
NEW_SHA="$(echo "$PROPOSAL" | jq -r '.commit')"
[ -n "$NEW_SHA" ] && [ "$NEW_SHA" != "null" ] || fail "proposal returned no commit: $PROPOSAL"
pass "propose_file_change created one atomic commit on $BRANCH"

VALIDATE="$(mcp_call validate_proposed_change "$(jq -n --arg id "$REPO_ID" --arg sha "$NEW_SHA" \
  '{repo_id:$id,ref:$sha,image:"docker.io/alpine/git:latest",command:["sh","-c","test -f src/auth/session.rs && grep -q REQ-AUTH-001 src/auth/session.rs && grep -q expired src/auth/session.rs"],timeout_seconds:120}')")" || fail "validate_proposed_change transport failed"
echo "$VALIDATE" >"$ARTIFACT_DIR/12-manual-validation.json"
echo "$VALIDATE" | jq -e '.succeeded == true' >/dev/null || fail "isolated validation failed: $VALIDATE"
pass "validate_proposed_change ran a real isolated Kubernetes Job successfully"

echo "== 7. Agent opens an MR; human boundary marks it ready; auto-verify runs =="
MR="$(mcp_call open_merge_request "$(jq -n --arg id "$REPO_ID" --arg branch "$BRANCH" \
  '{repo_id:$id,source_branch:$branch,target_branch:"main",title:"Reject expired sessions — REQ-AUTH-001",description:"Agent-generated implementation traced to OpenSpec REQ-AUTH-001. Manual sandbox validation passed before opening this draft MR."}')")" || fail "open_merge_request failed"
echo "$MR" >"$ARTIFACT_DIR/13-open-mr.json"
MR_ID="$(echo "$MR" | jq -r '.id')"
echo "$MR" | jq -e '.is_draft == true' >/dev/null || fail "agent MR was not a draft"
pass "open_merge_request created a draft MR ($MR_ID)"

curl -sf -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/mark-ready" \
  -H "$AUTH" >/dev/null || fail "mark-ready failed"
pass "operator marked the MR ready; automatic verification was triggered"

CHECKS='[]'
CHECK_FOUND=0
i=0
while [ "$i" -lt 30 ]; do
  CHECKS="$(curl -sf "$BASE/repos/$REPO_ID/commits/$NEW_SHA/check-runs" -H "$AUTH" 2>/dev/null || echo '[]')"
  if echo "$CHECKS" | jq -e '.[] | select(.context == "agent/validate" and .conclusion == "success")' >/dev/null 2>&1; then CHECK_FOUND=1; break; fi
  i=$((i + 1))
  sleep 2
done
echo "$CHECKS" >"$ARTIFACT_DIR/14-automatic-check-runs.json"
[ "$CHECK_FOUND" = "1" ] || fail "automatic agent/validate check did not succeed within 60 seconds: $CHECKS"
pass "automatic .platform/verify.yaml check completed successfully"

DIFF="$(mcp_call get_diff "$(jq -n --arg repo "$REPO_ID" --arg mr "$MR_ID" '{repo_id:$repo,mr_id:$mr}')")" || fail "get_diff failed"
echo "$DIFF" >"$ARTIFACT_DIR/15-mr-diff.json"
echo "$DIFF" | jq -e '.files | length == 2' >/dev/null || fail "MR diff is not the expected two-file atomic change"
pass "get_diff exposes the two-file agent change"

REVIEW="$(mcp_call submit_review "$(jq -n --arg repo "$REPO_ID" --arg mr "$MR_ID" '{repo_id:$repo,mr_id:$mr,state:"approved"}')")" || fail "submit_review failed"
echo "$REVIEW" >"$ARTIFACT_DIR/16-agent-review.json"
echo "$REVIEW" | jq -e '.state == "approved" and .author_kind == "agent"' >/dev/null || fail "agent review was not recorded as agent/approved"
pass "agent review recorded with author_kind=agent"

ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,limit:50}')")" || fail "list_agent_activity failed"
echo "$ACTIVITY" >"$ARTIFACT_DIR/17-agent-activity.json"
echo "$ACTIVITY" | jq -e '[.entries[].action] | any(. == "propose_file_change") and any(. == "open_merge_request") and any(. == "submit_review")' >/dev/null || fail "provenance ledger misses an agent action"
pass "list_agent_activity shows proposal, MR and review provenance"

echo "== 8. Revoke the grant and prove the next MCP call is denied =="
curl -sf -X DELETE "$BASE/pats/$PAT_ID" -H "$AUTH" >/dev/null || fail "PAT revocation failed"
REVOKED_RESPONSE="$(curl -s -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -H "mcp-session-id: $MCP_SESSION" -H "Authorization: Bearer $AGENT_PAT" \
  -d '{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"name":"list_repositories","arguments":{}}}' \
  | grep '^data: ' | tail -1 | sed 's/^data: //')"
echo "$REVOKED_RESPONSE" | jq -e '.error' >"$ARTIFACT_DIR/18-revoked-token-error.json" || fail "revoked PAT was still accepted"
pass "revoked agent PAT is rejected on the very next MCP call"

MANIFEST="$(jq -n \
  --arg base "$BASE" --arg org "$ORG_ID" --arg repo "$REPO_ID" --arg address "$ADDRESS" \
  --arg mr "$MR_ID" --arg sha "$NEW_SHA" --arg branch "$BRANCH" --arg pat "$PAT_ID" \
  '{scenario:"agent-showcase",base_url:$base,org_id:$org,repo_id:$repo,repo_address:$address,mr_id:$mr,proposed_sha:$sha,source_branch:$branch,agent_grant_id:$pat,urls:{repo:($base+"/repos/"+$repo+"/tree"),spec:($base+"/repos/"+$repo+"/spec"),mr:($base+"/repos/"+$repo+"/merge-requests/"+$mr),activity:($base+"/repos/"+$repo+"/agent-activity"),grants:($base+"/agent-grants")}}')"
echo "$MANIFEST" >"$ARTIFACT_DIR/manifest.json"
jq -n --argjson pass "$PASS" --argjson fail "$FAIL" \
  '{scenario:"agent-showcase",status:(if $fail == 0 then "passed" else "failed" end),passed:$pass,failed:$fail}' \
  >"$ARTIFACT_DIR/result.json"

echo
echo "== summary: $PASS passed, $FAIL failed =="
echo "evidence: $ARTIFACT_DIR"
