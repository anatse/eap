#!/bin/sh
# Agent-Ready showcase: a reproducible, black-box run of the platform's
# agent lifecycle against the real HTTPS server and real MCP transport.
#
# The script deliberately leaves the generated manifest, MCP responses and
# summary in AGENT_ARTIFACT_DIR. No credential is written there: all three
# one-time PATs are held only in this process and revoked before it exits.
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
VALIDATION_IMAGE="${AGENT_VALIDATION_IMAGE:-docker.io/alpine/git:latest}"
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
AGENT_ONE_PAT=""
PAT_ONE_ID=""
AGENT_TWO_PAT=""
PAT_TWO_ID=""
AGENT_THREE_PAT=""
PAT_THREE_ID=""
MCP_SESSION=""
MCP_SESSION_ONE=""
MCP_SESSION_TWO=""
MCP_SESSION_THREE=""
PASS=0
FAIL=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL: $1" >&2; exit 1; }

json_file() {
  name="$1"
  shift
  "$@" >"$ARTIFACT_DIR/$name"
}

mcp_call_as() {
  agent_token="$1"
  agent_session="$2"
  tool_name="$3"
  arguments_json="$4"
  body="$(jq -n --arg name "$tool_name" --argjson args "$arguments_json" \
    '{jsonrpc:"2.0", id:2, method:"tools/call", params:{name:$name, arguments:$args}}')"
  response="$(curl -sf -X POST "$BASE/mcp" \
    -H "Host: 127.0.0.1" -H "Content-Type: application/json" \
    -H "Accept: application/json, text/event-stream" \
    -H "mcp-session-id: $agent_session" -H "Authorization: Bearer $agent_token" \
    -d "$body")" || return 1
  json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
  if echo "$json_line" | jq -e '.result.structuredContent' >/dev/null 2>&1; then
    echo "$json_line" | jq -c '.result.structuredContent'
  else
    echo "$json_line"
  fi
}

mcp_call() {
  mcp_call_as "$AGENT_PAT" "$MCP_SESSION" "$1" "$2"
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
    '{name:"agent-showcase-one-run",kind:"agent",repo_ids:[$repo],path_globs:["","openspec/*","src/*","tests/*","architecture.yaml"],tool_allowlist:["list_repositories","get_repo_tree","get_file_content","search_commits","semantic_search_commits","semantic_search_files","semantic_search_merge_requests","semantic_search_specifications","semantic_search_architecture","semantic_search_decisions","validate_proposed_change","propose_file_change","open_merge_request","get_merge_request","list_mr_reviews","submit_review","get_diff","list_agent_activity","index_repository","find_code_references","explain_commit","record_decision"]}')")" || fail "POST /pats failed"
PAT_ID="$(echo "$PAT_RESPONSE" | jq -r '.id')"
AGENT_PAT="$(echo "$PAT_RESPONSE" | jq -r '.token')"
[ -n "$AGENT_PAT" ] && [ "$AGENT_PAT" != "null" ] || fail "scoped PAT was not returned"
AGENT_ONE_PAT="$AGENT_PAT"
PAT_ONE_ID="$PAT_ID"
echo "$PAT_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/03-agent-grant.json"
pass "agent 1 grant minted (token deliberately not stored)"

INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent-showcase","version":"1.0"}}}')" || fail "MCP initialize failed"
MCP_SESSION="$(echo "$INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION" ] || fail "MCP did not return mcp-session-id"
MCP_SESSION_ONE="$MCP_SESSION"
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

echo "== 4a. GPT-10c -- semantic_search_specifications finds the requirement and source SHA =="
SEMANTIC_SPECS="{}"
SPEC_REQUIREMENT_FOUND=0
i=0
while [ "$i" -lt 8 ]; do
  SEMANTIC_SPECS="$(mcp_call semantic_search_specifications "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"a requirement that rejects authentication sessions after expiration",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC_SPECS" | jq -e '.hits[] | select(.requirement_key == "REQ-AUTH-001")' >/dev/null 2>&1; then SPEC_REQUIREMENT_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 8 ] && sleep 4
done
echo "$SEMANTIC_SPECS" >"$ARTIFACT_DIR/06a-semantic-specification-search.json"
[ "$SPEC_REQUIREMENT_FOUND" = "1" ] || fail "semantic OpenSpec index did not return REQ-AUTH-001 within 32 seconds: $SEMANTIC_SPECS"
echo "$SEMANTIC_SPECS" | jq -e '.hits[] | select(.requirement_key == "REQ-AUTH-001" and (.source_sha | length == 40))' >/dev/null || fail "semantic OpenSpec hit has no source SHA: $SEMANTIC_SPECS"
pass "semantic_search_specifications returned REQ-AUTH-001 with its projection SHA"

echo "== 4b. GPT-10d -- semantic_search_architecture finds the owning boundary and source SHA =="
SEMANTIC_ARCH="{}"
ARCH_ELEMENT_FOUND=0
i=0
while [ "$i" -lt 8 ]; do
  SEMANTIC_ARCH="$(mcp_call semantic_search_architecture "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"the component responsible for authenticating sessions and handling expiration",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC_ARCH" | jq -e '.hits[] | select(.stable_id == "ARCH-SESSION-AUTH")' >/dev/null 2>&1; then ARCH_ELEMENT_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 8 ] && sleep 4
done
echo "$SEMANTIC_ARCH" >"$ARTIFACT_DIR/06b-semantic-architecture-search.json"
[ "$ARCH_ELEMENT_FOUND" = "1" ] || fail "semantic architecture index did not return ARCH-SESSION-AUTH within 32 seconds: $SEMANTIC_ARCH"
echo "$SEMANTIC_ARCH" | jq -e '.hits[] | select(.stable_id == "ARCH-SESSION-AUTH" and (.source_sha | length == 40))' >/dev/null || fail "semantic architecture hit has no source SHA: $SEMANTIC_ARCH"
pass "semantic_search_architecture returned ARCH-SESSION-AUTH with its projection SHA"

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

echo "== 5a. GPT-10a -- semantic_search_files returns a source path and blob identity =="
SEMANTIC_FILES="{}"
FILE_FOUND=0
i=0
while [ "$i" -lt 8 ]; do
  SEMANTIC_FILES="$(mcp_call semantic_search_files "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"a source file that rejects sessions after expiration",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC_FILES" | jq -e '.hits | length >= 1' >/dev/null 2>&1; then FILE_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 8 ] && sleep 4
done
echo "$SEMANTIC_FILES" >"$ARTIFACT_DIR/10a-semantic-file-search.json"
[ "$FILE_FOUND" = "1" ] || fail "semantic file index did not return a hit within 32 seconds: $SEMANTIC_FILES"
echo "$SEMANTIC_FILES" | jq -e '.hits[0].path and (.hits[0].blob_oid | length == 40)' >/dev/null || fail "semantic file hit has no inspectable path/blob identity: $SEMANTIC_FILES"
pass "semantic_search_files returned a real path with its indexed blob identity"

echo "== 6. Agent proposes a multi-file change and validates it in isolation =="
BRANCH="agent/implement-expired-session-$SUFFIX"
PROPOSAL="$(mcp_call propose_file_change "$(jq -n --arg id "$REPO_ID" --arg branch "$BRANCH" \
  '{repo_id:$id,new_branch:$branch,base_ref:"main",files:[
    {path:"src/auth/session.rs",content:"/// Implements OpenSpec requirement REQ-AUTH-001: expired sessions are rejected.\npub fn is_valid(expires_at_epoch: i64, now_epoch: i64) -> bool {\n    expires_at_epoch >= now_epoch\n}\n"},
    {path:"tests/session_test.sh",content:"#!/bin/sh\n# REQ-AUTH-001: expired sessions are rejected\ngrep -q expired ../src/auth/session.rs\n"}
  ],message:"feat: reject expired sessions (REQ-AUTH-001)",author_name:"Specification Agent",author_email:"agent-one@example.com",model_id:"specification-agent",prompt_hash:"demo-requirement-auth-001"}')")" || fail "propose_file_change failed"
echo "$PROPOSAL" >"$ARTIFACT_DIR/11-proposal.json"
NEW_SHA="$(echo "$PROPOSAL" | jq -r '.commit')"
[ -n "$NEW_SHA" ] && [ "$NEW_SHA" != "null" ] || fail "proposal returned no commit: $PROPOSAL"
pass "propose_file_change created one atomic commit on $BRANCH"

VALIDATE="$(mcp_call validate_proposed_change "$(jq -n --arg id "$REPO_ID" --arg sha "$NEW_SHA" --arg image "$VALIDATION_IMAGE" \
  '{repo_id:$id,ref:$sha,image:$image,command:["sh","-c","test -f src/auth/session.rs && grep -q REQ-AUTH-001 src/auth/session.rs && grep -q expired src/auth/session.rs"],timeout_seconds:120}')")" || fail "validate_proposed_change transport failed"
echo "$VALIDATE" >"$ARTIFACT_DIR/12-manual-validation.json"
echo "$VALIDATE" | jq -e '.succeeded == true' >/dev/null || fail "isolated validation failed: $VALIDATE"
pass "validate_proposed_change ran a real isolated Kubernetes Job successfully"

echo "== 7. Agent opens an MR; human boundary marks it ready; auto-verify runs =="
MR="$(mcp_call open_merge_request "$(jq -n --arg id "$REPO_ID" --arg branch "$BRANCH" \
  '{repo_id:$id,source_branch:$branch,target_branch:"main",title:"Reject expired sessions — REQ-AUTH-001",description:"Specification Agent implementation traced to OpenSpec REQ-AUTH-001. Manual sandbox validation passed before opening this draft MR.",model_id:"specification-agent",prompt_hash:"demo-requirement-auth-001"}')")" || fail "open_merge_request failed"
echo "$MR" >"$ARTIFACT_DIR/13-open-mr.json"
MR_ID="$(echo "$MR" | jq -r '.id')"
echo "$MR" | jq -e '.is_draft == true' >/dev/null || fail "agent MR was not a draft"
pass "open_merge_request created a draft MR ($MR_ID)"

echo "== 7a. GPT-10b -- semantic_search_merge_requests finds review context and source revision =="
SEMANTIC_MRS="{}"
MR_FOUND=0
i=0
while [ "$i" -lt 8 ]; do
  SEMANTIC_MRS="$(mcp_call semantic_search_merge_requests "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"a change that rejects expired authentication sessions",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC_MRS" | jq -e --arg mr "$MR_ID" '.hits[] | select(.mr_id == $mr)' >/dev/null 2>&1; then MR_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 8 ] && sleep 4
done
echo "$SEMANTIC_MRS" >"$ARTIFACT_DIR/10b-semantic-mr-search.json"
[ "$MR_FOUND" = "1" ] || fail "semantic MR index did not return the newly opened MR within 32 seconds: $SEMANTIC_MRS"
echo "$SEMANTIC_MRS" | jq -e --arg mr "$MR_ID" '.hits[] | select(.mr_id == $mr and (.source_sha | length == 40))' >/dev/null || fail "semantic MR hit has no indexed source SHA: $SEMANTIC_MRS"
pass "semantic_search_merge_requests returned the MR by meaning with its source revision"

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

REVIEW="$(mcp_call submit_review "$(jq -n --arg repo "$REPO_ID" --arg mr "$MR_ID" '{repo_id:$repo,mr_id:$mr,state:"approved",model_id:"specification-agent",prompt_hash:"demo-requirement-auth-001"}')")" || fail "submit_review failed"
echo "$REVIEW" >"$ARTIFACT_DIR/16-agent-review.json"
echo "$REVIEW" | jq -e '.state == "approved" and .author_kind == "agent"' >/dev/null || fail "agent review was not recorded as agent/approved"
pass "agent review recorded with author_kind=agent"

echo "== 7b. GPT-10e -- semantic_search_decisions finds the agent rationale and commit link =="
DECISION="$(mcp_call record_decision "$(jq -n --arg id "$REPO_ID" --arg sha "$NEW_SHA" --arg mr "$MR_ID" \
  '{repo_id:$id,commit:$sha,mr_id:$mr,title:"Reject expired sessions at the gateway",body:"Use signed expiration claims at the gateway so every service rejects stale sessions consistently.",confidence:0.92,model_id:"specification-agent",prompt_hash:"demo-requirement-auth-001"}')")" || fail "record_decision failed"
echo "$DECISION" >"$ARTIFACT_DIR/16a-agent-decision.json"
DECISION_ID="$(echo "$DECISION" | jq -r '.id')"
[ -n "$DECISION_ID" ] && [ "$DECISION_ID" != "null" ] || fail "record_decision returned no decision id: $DECISION"
pass "agent recorded rationale linked to the implementation commit and MR"

SEMANTIC_DECISIONS="{}"
DECISION_FOUND=0
i=0
while [ "$i" -lt 8 ]; do
  SEMANTIC_DECISIONS="$(mcp_call semantic_search_decisions "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,query:"why should authentication sessions be rejected consistently at the gateway",limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC_DECISIONS" | jq -e --arg decision "$DECISION_ID" '.hits[] | select(.decision_id == $decision)' >/dev/null 2>&1; then DECISION_FOUND=1; break; fi
  i=$((i + 1))
  [ "$i" -lt 8 ] && sleep 4
done
echo "$SEMANTIC_DECISIONS" >"$ARTIFACT_DIR/16b-semantic-decision-search.json"
[ "$DECISION_FOUND" = "1" ] || fail "semantic decision index did not return the new rationale within 32 seconds: $SEMANTIC_DECISIONS"
echo "$SEMANTIC_DECISIONS" | jq -e --arg decision "$DECISION_ID" --arg sha "$NEW_SHA" '.hits[] | select(.decision_id == $decision and .commit_sha == $sha and .author_kind == "agent")' >/dev/null || fail "semantic decision hit lost its commit link or author kind: $SEMANTIC_DECISIONS"
pass "semantic_search_decisions returned the agent rationale with its commit link"

ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,limit:50}')")" || fail "list_agent_activity failed"
echo "$ACTIVITY" >"$ARTIFACT_DIR/17-agent-activity.json"
echo "$ACTIVITY" | jq -e '[.entries[].action] | any(. == "propose_file_change") and any(. == "open_merge_request") and any(. == "submit_review")' >/dev/null || fail "provenance ledger misses an agent action"
pass "list_agent_activity shows proposal, MR and review provenance"

echo "== 8. Agents 2 and 3 work in parallel on stacked MRs =="
PAT_TWO_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" \
  -H 'Content-Type: application/json' -d "$(jq -n --arg repo "$REPO_ID" \
    '{name:"agent-showcase-two",kind:"agent",repo_ids:[$repo],path_globs:["","openspec/*","src/*","tests/*"],tool_allowlist:["get_repo_tree","get_file_content","get_merge_request","get_diff","validate_proposed_change","propose_file_change","open_merge_request","list_agent_activity"]}')")" \
  || fail "second agent grant mint failed"
PAT_TWO_ID="$(echo "$PAT_TWO_RESPONSE" | jq -r '.id')"
AGENT_TWO_PAT="$(echo "$PAT_TWO_RESPONSE" | jq -r '.token')"
[ -n "$AGENT_TWO_PAT" ] && [ "$AGENT_TWO_PAT" != "null" ] || fail "second agent PAT was not returned"
echo "$PAT_TWO_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/19-agent-two-grant.json"

PAT_THREE_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" \
  -H 'Content-Type: application/json' -d "$(jq -n --arg repo "$REPO_ID" \
    '{name:"agent-showcase-three",kind:"agent",repo_ids:[$repo],path_globs:["","openspec/*","src/*","tests/*"],tool_allowlist:["get_repo_tree","get_file_content","get_merge_request","get_diff","validate_proposed_change","propose_file_change","open_merge_request","list_agent_activity"]}')")" \
  || fail "third agent grant mint failed"
PAT_THREE_ID="$(echo "$PAT_THREE_RESPONSE" | jq -r '.id')"
AGENT_THREE_PAT="$(echo "$PAT_THREE_RESPONSE" | jq -r '.token')"
[ -n "$AGENT_THREE_PAT" ] && [ "$AGENT_THREE_PAT" != "null" ] || fail "third agent PAT was not returned"
echo "$PAT_THREE_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/20-agent-three-grant.json"
pass "agents 2 and 3 received separate scoped grants"

INIT_HEADERS_TWO="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent-showcase-two","version":"1.0"}}}')" \
  || fail "second MCP initialize failed"
MCP_SESSION_TWO="$(echo "$INIT_HEADERS_TWO" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION_TWO" ] || fail "second MCP session id missing"
INIT_HEADERS_THREE="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":4,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent-showcase-three","version":"1.0"}}}')" \
  || fail "third MCP initialize failed"
MCP_SESSION_THREE="$(echo "$INIT_HEADERS_THREE" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION_THREE" ] || fail "third MCP session id missing"
pass "agents 2 and 3 established separate MCP sessions"

# The platform intentionally allows only one validation Job per principal at a
# time. The agents still work concurrently on discovery, proposals and MR
# creation; this tiny demo lock lets their independent validation steps queue
# instead of turning a valid parallel workflow into a race on the quota.
VALIDATION_LOCK="$ARTIFACT_DIR/.validation.lock"
acquire_validation_slot() {
  while ! mkdir "$VALIDATION_LOCK" 2>/dev/null; do sleep 0.2; done
}
release_validation_slot() {
  rmdir "$VALIDATION_LOCK"
}

run_parallel_agent() {
  label="$1"
  agent_token="$2"
  agent_session="$3"
  child_branch="$4"
  file_path="$5"
  file_content="$6"
  agent_name="$7"
  agent_email="$8"
  model_id="$9"
  prompt_hash="${10}"
  title="${11}"
  message="${12}"
  start_ms="$(date +%s%3N)"
  parent_args="$(jq -n --arg repo "$REPO_ID" --arg mr "$MR_ID" '{repo_id:$repo,mr_id:$mr}')"
  parent_diff="$(mcp_call_as "$agent_token" "$agent_session" get_diff "$parent_args")" || return 1
  echo "$parent_diff" >"$ARTIFACT_DIR/${label}-parent-diff.json"
  echo "$parent_diff" | jq -e '.files | length == 2' >/dev/null || return 1
  proposal_args="$(jq -n --arg id "$REPO_ID" --arg branch "$child_branch" --arg base "$BRANCH" --arg path "$file_path" --arg content "$file_content" --arg name "$agent_name" --arg email "$agent_email" --arg model "$model_id" --arg prompt "$prompt_hash" --arg msg "$message" \
    '{repo_id:$id,new_branch:$branch,base_ref:$base,files:[{path:$path,content:$content}],message:$msg,author_name:$name,author_email:$email,model_id:$model,prompt_hash:$prompt}')"
  proposal="$(mcp_call_as "$agent_token" "$agent_session" propose_file_change "$proposal_args")" || return 1
  echo "$proposal" >"$ARTIFACT_DIR/${label}-proposal.json"
  child_sha="$(echo "$proposal" | jq -r '.commit')"
  [ -n "$child_sha" ] && [ "$child_sha" != "null" ] || return 1
  validate_args="$(jq -n --arg id "$REPO_ID" --arg sha "$child_sha" --arg image "$VALIDATION_IMAGE" --arg model "$model_id" --arg prompt "$prompt_hash" --arg path "$file_path" \
    '{repo_id:$id,ref:$sha,image:$image,command:["sh","-c",("test -f "+$path+" && grep -q REQ-AUTH-001 "+$path)],timeout_seconds:120,model_id:$model,prompt_hash:$prompt}')"
  acquire_validation_slot
  if validation="$(mcp_call_as "$agent_token" "$agent_session" validate_proposed_change "$validate_args")"; then
    validation_status=0
  else
    validation_status=$?
  fi
  release_validation_slot
  [ "$validation_status" -eq 0 ] || return 1
  echo "$validation" >"$ARTIFACT_DIR/${label}-validation.json"
  echo "$validation" | jq -e '.succeeded == true' >/dev/null || return 1
  mr_args="$(jq -n --arg id "$REPO_ID" --arg branch "$child_branch" --arg parent "$MR_ID" --arg title "$title" --arg model "$model_id" --arg prompt "$prompt_hash" \
    '{repo_id:$id,source_branch:$branch,target_branch:"main",stacked_on_mr_id:$parent,title:$title,description:"This incremental change was prepared in parallel on top of the parent MR.",model_id:$model,prompt_hash:$prompt}')"
  child_mr="$(mcp_call_as "$agent_token" "$agent_session" open_merge_request "$mr_args")" || return 1
  echo "$child_mr" >"$ARTIFACT_DIR/${label}-mr.json"
  child_mr_id="$(echo "$child_mr" | jq -r '.id')"
  [ -n "$child_mr_id" ] && [ "$child_mr_id" != "null" ] || return 1
  echo "$child_mr" | jq -e '.is_draft == true' >/dev/null || return 1
  child_before="$(curl -sf "$BASE/repos/$REPO_ID/merge-requests/$child_mr_id" -H "$AUTH")" || return 1
  echo "$child_before" >"$ARTIFACT_DIR/${label}-before-parent-merge.json"
  echo "$child_before" | jq -e --arg parent "$MR_ID" --arg branch "$BRANCH" '.stacked_on.id == $parent and .target_branch == $branch and .status == "open"' >/dev/null || return 1
  end_ms="$(date +%s%3N)"
  jq -n --arg agent "$label" --arg model "$model_id" --arg start "$start_ms" --arg end "$end_ms" --arg branch "$child_branch" --arg sha "$child_sha" --arg mr "$child_mr_id" \
    '{agent:$agent,model_id:$model,start_ms:($start|tonumber),end_ms:($end|tonumber),source_branch:$branch,commit:$sha,mr_id:$mr}' >"$ARTIFACT_DIR/${label}-window.json"
}

AGENT_TWO_BRANCH="agent/current-session-regression-$SUFFIX"
AGENT_THREE_BRANCH="agent/session-boundary-regression-$SUFFIX"
run_parallel_agent "agent-two" "$AGENT_TWO_PAT" "$MCP_SESSION_TWO" "$AGENT_TWO_BRANCH" \
  "tests/current_session_test.sh" "#!/bin/sh\n# REQ-AUTH-001: current sessions continue\ngrep -q \\\"REQ-AUTH-001\\\" ../src/auth/session.rs\n" \
  "Implementation Agent" "agent-two@example.com" "implementation-agent" "demo-requirement-auth-001-current" \
  "Add current-session regression — REQ-AUTH-001" "test: cover current session path (REQ-AUTH-001)" &
AGENT_TWO_PID=$!
run_parallel_agent "agent-three" "$AGENT_THREE_PAT" "$MCP_SESSION_THREE" "$AGENT_THREE_BRANCH" \
  "tests/session_boundary_test.sh" "#!/bin/sh\n# REQ-AUTH-001: boundary behavior is covered\ngrep -q \\\"REQ-AUTH-001\\\" ../src/auth/session.rs\n" \
  "Boundary Agent" "agent-three@example.com" "boundary-agent" "demo-requirement-auth-001-boundary" \
  "Add session boundary regression — REQ-AUTH-001" "test: cover session boundary behavior (REQ-AUTH-001)" &
AGENT_THREE_PID=$!
if ! wait "$AGENT_TWO_PID"; then fail "agent 2 parallel stacked workflow failed"; fi
if ! wait "$AGENT_THREE_PID"; then fail "agent 3 parallel stacked workflow failed"; fi

AGENT_TWO_MR_ID="$(jq -r '.id' "$ARTIFACT_DIR/agent-two-mr.json")"
AGENT_THREE_MR_ID="$(jq -r '.id' "$ARTIFACT_DIR/agent-three-mr.json")"
AGENT_TWO_SHA="$(jq -r '.commit' "$ARTIFACT_DIR/agent-two-proposal.json")"
AGENT_THREE_SHA="$(jq -r '.commit' "$ARTIFACT_DIR/agent-three-proposal.json")"
AGENT_TWO_START="$(jq -r '.start_ms' "$ARTIFACT_DIR/agent-two-window.json")"
AGENT_TWO_END="$(jq -r '.end_ms' "$ARTIFACT_DIR/agent-two-window.json")"
AGENT_THREE_START="$(jq -r '.start_ms' "$ARTIFACT_DIR/agent-three-window.json")"
AGENT_THREE_END="$(jq -r '.end_ms' "$ARTIFACT_DIR/agent-three-window.json")"
[ "$PAT_TWO_ID" != "$PAT_THREE_ID" ] || fail "parallel agents unexpectedly share a grant"
pass "agent 2 and agent 3 use different grant ids"
[ "$MCP_SESSION_TWO" != "$MCP_SESSION_THREE" ] || fail "parallel agents unexpectedly share an MCP session"
pass "agent 2 and agent 3 use different MCP sessions"
jq -e '.files | length == 2 and any(.[]; .path == "src/auth/session.rs")' "$ARTIFACT_DIR/agent-two-parent-diff.json" >/dev/null \
  || fail "agent 2 did not read the complete parent diff"
pass "agent 2 read the complete parent diff"
jq -e '.files | length == 2 and any(.[]; .path == "src/auth/session.rs")' "$ARTIFACT_DIR/agent-three-parent-diff.json" >/dev/null \
  || fail "agent 3 did not read the complete parent diff"
pass "agent 3 read the complete parent diff"
[ "$AGENT_TWO_SHA" != "$AGENT_THREE_SHA" ] || fail "parallel agents produced the same commit"
pass "parallel agents produced different commits"
[ "$AGENT_TWO_BRANCH" != "$AGENT_THREE_BRANCH" ] || fail "parallel agents share a source branch"
pass "parallel agents use different source branches"
jq -e '.succeeded == true and .outcome == "completed"' "$ARTIFACT_DIR/agent-two-validation.json" >/dev/null \
  || fail "agent 2 validation did not succeed"
pass "agent 2 change passed its isolated validation"
jq -e '.succeeded == true and .outcome == "completed"' "$ARTIFACT_DIR/agent-three-validation.json" >/dev/null \
  || fail "agent 3 validation did not succeed"
pass "agent 3 change passed its isolated validation"
jq -e --arg id "$AGENT_TWO_MR_ID" --arg branch "$AGENT_TWO_BRANCH" --arg parent "$MR_ID" --arg base "$BRANCH" \
  '.id == $id and .is_draft == true and .source_branch == $branch and .target_branch == $base and .stacked_on.id == $parent and .status == "open"' \
  "$ARTIFACT_DIR/agent-two-before-parent-merge.json" >/dev/null || fail "agent 2 MR is not a valid stacked draft"
pass "agent 2 opened a draft stacked MR on the parent"
jq -e --arg id "$AGENT_THREE_MR_ID" --arg branch "$AGENT_THREE_BRANCH" --arg parent "$MR_ID" --arg base "$BRANCH" \
  '.id == $id and .is_draft == true and .source_branch == $branch and .target_branch == $base and .stacked_on.id == $parent and .status == "open"' \
  "$ARTIFACT_DIR/agent-three-before-parent-merge.json" >/dev/null || fail "agent 3 MR is not a valid stacked draft"
pass "agent 3 opened a draft stacked MR on the parent"
[ "$AGENT_TWO_START" -lt "$AGENT_THREE_END" ] && [ "$AGENT_THREE_START" -lt "$AGENT_TWO_END" ] \
  || fail "parallel agent windows did not overlap"
jq -n --arg a2s "$AGENT_TWO_START" --arg a2e "$AGENT_TWO_END" --arg a3s "$AGENT_THREE_START" --arg a3e "$AGENT_THREE_END" \
  --arg a2 "$AGENT_TWO_MR_ID" --arg a3 "$AGENT_THREE_MR_ID" --arg parent "$MR_ID" \
  '{parallel:true,overlap:true,parent_mr_id:$parent,agents:[{name:"agent-two",mr_id:$a2,start_ms:($a2s|tonumber),end_ms:($a2e|tonumber)},{name:"agent-three",mr_id:$a3,start_ms:($a3s|tonumber),end_ms:($a3e|tonumber)}]}' \
  >"$ARTIFACT_DIR/30-parallel-agent-run.json"
pass "agents 2 and 3 completed overlapping stacked-MR workflows"

echo "== 9. Human merges the parent; platform retargets both children =="
MERGE_STATUS="$(curl -s -o "$ARTIFACT_DIR/31-parent-mr-merge.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/merge" -H "$AUTH")"
[ "$MERGE_STATUS" = "200" ] || fail "parent MR merge returned $MERGE_STATUS: $(cat "$ARTIFACT_DIR/31-parent-mr-merge.json")"
pass "human merged the parent MR"

AGENT_TWO_AFTER="$(curl -sf "$BASE/repos/$REPO_ID/merge-requests/$AGENT_TWO_MR_ID" -H "$AUTH")" || fail "could not read agent 2 stacked MR after parent merge"
AGENT_THREE_AFTER="$(curl -sf "$BASE/repos/$REPO_ID/merge-requests/$AGENT_THREE_MR_ID" -H "$AUTH")" || fail "could not read agent 3 stacked MR after parent merge"
echo "$AGENT_TWO_AFTER" >"$ARTIFACT_DIR/32-agent-two-after-parent-merge.json"
echo "$AGENT_THREE_AFTER" >"$ARTIFACT_DIR/33-agent-three-after-parent-merge.json"
for child_after in "$AGENT_TWO_AFTER" "$AGENT_THREE_AFTER"; do
  echo "$child_after" | jq -e --arg parent "$MR_ID" '.stacked_on.id == $parent and .stacked_on.status == "merged" and .target_branch == "main" and .status == "open"' >/dev/null \
    || fail "parent merge did not retarget one of the open children: $child_after"
done
pass "parent merge retargeted both open children from $BRANCH to main"
jq -e --arg parent "$MR_ID" '.stacked_on.id == $parent and .stacked_on.status == "merged" and .target_branch == "main" and .status == "open"' "$ARTIFACT_DIR/32-agent-two-after-parent-merge.json" >/dev/null \
  || fail "agent 2 child was not retargeted to main"
pass "agent 2 child independently retargeted to main"
jq -e --arg parent "$MR_ID" '.stacked_on.id == $parent and .stacked_on.status == "merged" and .target_branch == "main" and .status == "open"' "$ARTIFACT_DIR/33-agent-three-after-parent-merge.json" >/dev/null \
  || fail "agent 3 child was not retargeted to main"
pass "agent 3 child independently retargeted to main"

STACKED_ACTIVITY="$(mcp_call_as "$AGENT_TWO_PAT" "$MCP_SESSION_TWO" list_agent_activity "$(jq -n --arg id "$REPO_ID" '{repo_id:$id,limit:100}')")" || fail "parallel agent activity read failed"
echo "$STACKED_ACTIVITY" >"$ARTIFACT_DIR/34-three-agent-activity.json"
echo "$STACKED_ACTIVITY" | jq -e '[.entries[].model_id] | any(. == "specification-agent") and any(. == "implementation-agent") and any(. == "boundary-agent")' >/dev/null \
  || fail "agent activity does not distinguish all three demo agents"
pass "agent activity records specification-agent, implementation-agent and boundary-agent"

echo "== 10. Revoke all grants and prove the next MCP calls are denied =="
curl -sf -X DELETE "$BASE/pats/$PAT_ONE_ID" -H "$AUTH" >/dev/null || fail "first PAT revocation failed"
curl -sf -X DELETE "$BASE/pats/$PAT_TWO_ID" -H "$AUTH" >/dev/null || fail "second PAT revocation failed"
curl -sf -X DELETE "$BASE/pats/$PAT_THREE_ID" -H "$AUTH" >/dev/null || fail "third PAT revocation failed"
REVOKE_ONE="$(curl -s -X POST "$BASE/mcp" -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" -H "mcp-session-id: $MCP_SESSION_ONE" -H "Authorization: Bearer $AGENT_ONE_PAT" -d '{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"name":"list_repositories","arguments":{}}}' | grep '^data: ' | tail -1 | sed 's/^data: //')"
REVOKE_TWO="$(curl -s -X POST "$BASE/mcp" -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" -H "mcp-session-id: $MCP_SESSION_TWO" -H "Authorization: Bearer $AGENT_TWO_PAT" -d '{"jsonrpc":"2.0","id":100,"method":"tools/call","params":{"name":"list_repositories","arguments":{}}}' | grep '^data: ' | tail -1 | sed 's/^data: //')"
REVOKE_THREE="$(curl -s -X POST "$BASE/mcp" -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" -H "mcp-session-id: $MCP_SESSION_THREE" -H "Authorization: Bearer $AGENT_THREE_PAT" -d '{"jsonrpc":"2.0","id":101,"method":"tools/call","params":{"name":"list_repositories","arguments":{}}}' | grep '^data: ' | tail -1 | sed 's/^data: //')"
echo "$REVOKE_ONE" >"$ARTIFACT_DIR/35-agent-one-revoked.json"
echo "$REVOKE_TWO" >"$ARTIFACT_DIR/36-agent-two-revoked.json"
echo "$REVOKE_THREE" >"$ARTIFACT_DIR/37-agent-three-revoked.json"
echo "$REVOKE_ONE" | jq -e '.error' >/dev/null || fail "revoked agent 1 PAT was still accepted"
echo "$REVOKE_TWO" | jq -e '.error' >/dev/null || fail "revoked agent 2 PAT was still accepted"
echo "$REVOKE_THREE" | jq -e '.error' >/dev/null || fail "revoked agent 3 PAT was still accepted"
pass "all three revoked agent PATs are denied on the next MCP call"

MANIFEST="$(jq -n \
  --arg base "$BASE" --arg org "$ORG_ID" --arg repo "$REPO_ID" --arg address "$ADDRESS" \
  --arg mr "$MR_ID" --arg child_mr "$AGENT_TWO_MR_ID" --arg child_mr_three "$AGENT_THREE_MR_ID" --arg sha "$NEW_SHA" --arg child_sha "$AGENT_TWO_SHA" --arg child_sha_three "$AGENT_THREE_SHA" --arg branch "$BRANCH" --arg child_branch "$AGENT_TWO_BRANCH" --arg child_branch_three "$AGENT_THREE_BRANCH" --arg pat "$PAT_ONE_ID" --arg pat_two "$PAT_TWO_ID" --arg pat_three "$PAT_THREE_ID" \
  '{scenario:"agent-showcase-parallel-stacked",base_url:$base,org_id:$org,repo_id:$repo,repo_address:$address,mr_id:$mr,child_mr_id:$child_mr,third_agent_mr_id:$child_mr_three,proposed_sha:$sha,child_sha:$child_sha,third_agent_sha:$child_sha_three,source_branch:$branch,child_source_branch:$child_branch,third_agent_source_branch:$child_branch_three,agent_grant_id:$pat,second_agent_grant_id:$pat_two,third_agent_grant_id:$pat_three,urls:{repo:($base+"/repos/"+$repo+"/tree"),spec:($base+"/repos/"+$repo+"/spec"),mr:($base+"/repos/"+$repo+"/merge-requests/"+$mr),child_mr:($base+"/repos/"+$repo+"/merge-requests/"+$child_mr),third_agent_mr:($base+"/repos/"+$repo+"/merge-requests/"+$child_mr_three),activity:($base+"/repos/"+$repo+"/agent-activity"),grants:($base+"/agent-grants")}}')"
echo "$MANIFEST" >"$ARTIFACT_DIR/manifest.json"
jq -n --argjson pass "$PASS" --argjson fail "$FAIL" \
  '{scenario:"agent-showcase-parallel-stacked",status:(if $fail == 0 then "passed" else "failed" end),passed:$pass,failed:$fail}' \
  >"$ARTIFACT_DIR/result.json"

echo
echo "== summary: $PASS passed, $FAIL failed =="
echo "evidence: $ARTIFACT_DIR"
