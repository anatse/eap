#!/bin/sh
# Phase 9e: prove that an agent-created commit and Merge Request retain a
# factual chain back to an OpenSpec requirement, repository change and
# adopted agent task. The run creates its own disposable demo objects and
# writes every MCP response to AGENT_ARTIFACT_DIR.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/phase9e-traceability-$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$ARTIFACT_DIR"

CURL_INSECURE=""
case "$BASE" in https://*) CURL_INSECURE="-k" ;; esac
curl() { command curl ${CURL_INSECURE:+'-k'} "$@"; }

WORKDIR="$(mktemp -d)"
OWNER_TOKEN=""
AGENT_PAT=""
PAT_ID=""
MCP_SESSION=""
DENY_BINDING_ID=""
PASS=0

cleanup() {
  if [ -n "$DENY_BINDING_ID" ] && [ -n "$OWNER_TOKEN" ]; then
    curl -s -X DELETE "$BASE/repos/$IMPL_ID/role-bindings/$DENY_BINDING_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null 2>&1 || true
  fi
  if [ -n "$PAT_ID" ] && [ -n "$OWNER_TOKEN" ]; then
    curl -s -X DELETE "$BASE/pats/$PAT_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null 2>&1 || true
  fi
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }

api_post() {
  endpoint="$1"
  body="$2"
  output="$3"
  curl -sS -o "$output" -w '%{http_code}' -X POST "$BASE$endpoint" \
    -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' -d "$body"
}

mcp_call() {
  tool="$1"
  arguments="$2"
  body="$(jq -n --arg name "$tool" --argjson args "$arguments" \
    '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$name,arguments:$args}}')"
  response="$(curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' \
    -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
    -H "mcp-session-id: $MCP_SESSION" -H "Authorization: Bearer $AGENT_PAT" -d "$body")" || return 1
  echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //'
}

echo "== Phase 9e traceability scenario against $BASE =="
curl -sf "$BASE/healthz" >/dev/null || fail "API is unavailable"
TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server \
  -d client_secret=platform-server-secret)" || fail "Keycloak is unavailable"
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != null ] || fail "Keycloak returned no owner token"
pass "real owner token acquired"

SUFFIX="$(date +%s)$$"
SYSTEM_STATUS="$(api_post /orgs "$(jq -n --arg name "Traceability System $SUFFIX" --arg slug "traceability_system_$SUFFIX" '{name:$name,slug:$slug}')" "$WORKDIR/system.json")"
[ "$SYSTEM_STATUS" = 201 ] || fail "creating System returned $SYSTEM_STATUS: $(cat "$WORKDIR/system.json")"
SYSTEM_ID="$(jq -r '.id' "$WORKDIR/system.json")"
PATCH_STATUS="$(curl -sS -o "$WORKDIR/system-kind.json" -w '%{http_code}' -X PATCH "$BASE/orgs/$SYSTEM_ID" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' -d '{"kind":"SYSTEM"}')"
[ "$PATCH_STATUS" = 200 ] || fail "marking System returned $PATCH_STATUS: $(cat "$WORKDIR/system-kind.json")"
SYSTEM_PATH="$(jq -r '.path' "$WORKDIR/system.json" | tr '.' '/')"
pass "System created ($SYSTEM_ID)"

IMPL_STATUS="$(api_post /repos "$(jq -n --arg path "traceability-implementation-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/implementation.json")"
[ "$IMPL_STATUS" = 201 ] || fail "creating implementation repo returned $IMPL_STATUS: $(cat "$WORKDIR/implementation.json")"
IMPL_ID="$(jq -r '.id' "$WORKDIR/implementation.json")"
IMPL_PATH="$(jq -r '.path' "$WORKDIR/implementation.json")"
MEMBER_STATUS="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$IMPL_ID" '{repo_id:$repo,role:"IMPLEMENTATION"}')" "$WORKDIR/implementation-member.json")"
[ "$MEMBER_STATUS" = 201 ] || fail "adding implementation repository returned $MEMBER_STATUS: $(cat "$WORKDIR/implementation-member.json")"

SPEC_STATUS="$(api_post /repos "$(jq -n --arg path "traceability-spec-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/spec.json")"
[ "$SPEC_STATUS" = 201 ] || fail "creating spec repo returned $SPEC_STATUS: $(cat "$WORKDIR/spec.json")"
SPEC_ID="$(jq -r '.id' "$WORKDIR/spec.json")"
SPEC_PATH="$(jq -r '.path' "$WORKDIR/spec.json")"
SPEC_MEMBER_STATUS="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,role:"SPEC"}')" "$WORKDIR/spec-member.json")"
[ "$SPEC_MEMBER_STATUS" = 201 ] || fail "adding spec repository returned $SPEC_MEMBER_STATUS: $(cat "$WORKDIR/spec-member.json")"
pass "implementation and SPEC repositories registered in one System"

IMPL_WORK="$WORKDIR/implementation-work"
SPEC_WORK="$WORKDIR/spec-work"
git init -q -b main "$IMPL_WORK"
git -C "$IMPL_WORK" config user.email traceability@example.com
git -C "$IMPL_WORK" config user.name "Traceability Fixture"
mkdir -p "$IMPL_WORK/src"
printf '%s\n' 'pub fn session_is_valid(expires_at: i64, now: i64) -> bool { expires_at >= now }' >"$IMPL_WORK/src/session.rs"
git -C "$IMPL_WORK" add .
git -C "$IMPL_WORK" commit -q -m 'chore: seed session implementation'
IMPL_URL="$BASE/$SYSTEM_PATH/$IMPL_PATH.git"
GIT_SSL_NO_VERIFY=true git -C "$IMPL_WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$IMPL_URL" main

git init -q -b main "$SPEC_WORK"
git -C "$SPEC_WORK" config user.email traceability@example.com
git -C "$SPEC_WORK" config user.name "Traceability Fixture"
mkdir -p "$SPEC_WORK/openspec/specs/session-authentication" "$SPEC_WORK/openspec/changes/traceable-session/specs/session-authentication"
printf '%s\n' 'schema: spec-driven' >"$SPEC_WORK/openspec/config.yaml"
cat >"$SPEC_WORK/openspec/specs/session-authentication/spec.md" <<'EOF'
# Session authentication

## Requirements

### Requirement: Expired sessions are rejected
<!-- id: REQ-TRACE-SESSION-001 -->
The service MUST reject a session after its expiration time.

#### Scenario: Expired session
- **WHEN** the current time is later than the expiration time
- **THEN** the session is rejected
EOF
cat >"$SPEC_WORK/openspec/changes/traceable-session/proposal.md" <<'EOF'
# Reject expired sessions

## Why

Expired sessions must not remain usable.
EOF
cat >"$SPEC_WORK/openspec/changes/traceable-session/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Reject expired sessions in the implementation repository
EOF
cat >"$SPEC_WORK/openspec/changes/traceable-session/scope.yaml" <<EOF
repositories:
  - repo_id: $IMPL_ID
EOF
cat >"$SPEC_WORK/openspec/changes/traceable-session/specs/session-authentication/spec.md" <<'EOF'
## ADDED Requirements

### Requirement: Expiration is enforced
<!-- id: REQ-TRACE-SESSION-002 -->
The implementation MUST enforce the expiration requirement.

#### Scenario: Expiration boundary
- **WHEN** expiration is reached
- **THEN** access is denied
EOF
git -C "$SPEC_WORK" add .
git -C "$SPEC_WORK" commit -q -m 'spec: define expired session traceability change'
SPEC_URL="$BASE/$SYSTEM_PATH/$SPEC_PATH.git"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$SPEC_URL" main
pass "OpenSpec requirement and scoped change pushed to the real SPEC repository"

CHANGE_FILE="$ARTIFACT_DIR/change.json"
i=0
while [ "$i" -lt 60 ]; do
  status="$(curl -sS -o "$CHANGE_FILE" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/traceable-session" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e --arg repo "$IMPL_ID" 'any(.repository_changes[]; .repo_id == $repo)' "$CHANGE_FILE" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 60 ] || fail "OpenSpec projection did not appear: $(cat "$CHANGE_FILE" 2>/dev/null || true)"
REPOSITORY_CHANGE_ID="$(jq -r '.repository_changes[0].id' "$CHANGE_FILE")"
echo "$CHANGE_FILE" >"$ARTIFACT_DIR/01-change.json"
pass "OpenSpec projection created repository_change $REPOSITORY_CHANGE_ID"

# System-level adoption is intentionally a System write, not a repository
# write. A repository-scoped grant cannot authorize it even when it contains
# both member repositories; mint this demo grant under the owner identity so
# the real System ACL is evaluated for the whole chain.
PAT_RESPONSE="$(api_post /pats "$(jq -n '{name:"phase9e-traceability-agent",kind:"agent",tool_allowlist:["get_requirement","get_spec_change","get_change_trace","adopt_spec_change","propose_file_change","open_merge_request","list_agent_activity"]}')" "$WORKDIR/pat.json")"
[ "$PAT_RESPONSE" = 201 ] || fail "creating agent PAT returned $PAT_RESPONSE: $(cat "$WORKDIR/pat.json")"
PAT_ID="$(jq -r '.id' "$WORKDIR/pat.json")"
AGENT_PAT="$(jq -r '.token' "$WORKDIR/pat.json")"
echo "$(cat "$WORKDIR/pat.json")" | jq 'del(.token)' >"$ARTIFACT_DIR/02-agent-grant.json"
[ -n "$AGENT_PAT" ] && [ "$AGENT_PAT" != null ] || fail "agent PAT is missing"

INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"phase9e-traceability-agent","version":"1"}}}')"
MCP_SESSION="$(echo "$INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION" ] || fail "MCP session was not established"

REQUIREMENT="$(mcp_call get_requirement "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,requirement_key:"REQ-TRACE-SESSION-001"}')")" || fail "get_requirement transport failed"
echo "$REQUIREMENT" >"$ARTIFACT_DIR/03-requirement.json"
echo "$REQUIREMENT" | jq -e '.result.structuredContent.requirement.id == "REQ-TRACE-SESSION-001"' >/dev/null || fail "agent did not read stable requirement"
pass "agent reads the stable OpenSpec requirement through MCP"

ADOPTION="$(mcp_call adopt_spec_change "$(jq -n --arg system "$SYSTEM_ID" --arg repo "$IMPL_ID" '{system_id:$system,slug:"traceable-session",repo_id:$repo}')")" || fail "adopt_spec_change transport failed"
echo "$ADOPTION" >"$ARTIFACT_DIR/04-adoption.json"
echo "$ADOPTION" | jq -e '.result.structuredContent.repository_change_status == "IN_PROGRESS" and (.result.structuredContent.tasks | length == 1)' >/dev/null || fail "change adoption did not create one task"
AGENT_TASK_ID="$(echo "$ADOPTION" | jq -r '.result.structuredContent.tasks[0].id')"
pass "agent adopted the repository change as task $AGENT_TASK_ID"

TRACE_BEFORE="$(mcp_call get_change_trace "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"traceable-session"}')")" || fail "get_change_trace before artifacts failed"
echo "$TRACE_BEFORE" >"$ARTIFACT_DIR/05-trace-before-artifacts.json"
echo "$TRACE_BEFORE" | jq -e --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" '
  (.result.structuredContent.requirements | length == 1)
  and (.result.structuredContent.repositories | length == 1)
  and (.result.structuredContent.repositories[0].repository_change_id == $rc)
  and (.result.structuredContent.repositories[0].tasks[0].id == $task)
  and (.result.structuredContent.repositories[0].artifacts | length == 0)
' >/dev/null || fail "trace before artifacts is incomplete"
pass "get_change_trace returns requirement, repository change and adopted task"

BRANCH="agent/traceable-session-$SUFFIX"
PROPOSAL="$(mcp_call propose_file_change "$(jq -n --arg repo "$IMPL_ID" --arg branch "$BRANCH" --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" \
  '{repo_id:$repo,new_branch:$branch,base_ref:"main",files:[{path:"src/session.rs",content:"pub fn session_is_valid(expires_at: i64, now: i64) -> bool { expires_at > now }\n"}],message:"feat: enforce expired session requirement (REQ-TRACE-SESSION-001)",author_name:"Traceability Agent",author_email:"agent@example.com",model_id:"traceability-agent",prompt_hash:"trace-req-session-001",repository_change_id:$rc,agent_task_id:$task}')")" || fail "propose_file_change transport failed"
echo "$PROPOSAL" >"$ARTIFACT_DIR/06-proposal.json"
NEW_SHA="$(echo "$PROPOSAL" | jq -r '.result.structuredContent.commit')"
[ -n "$NEW_SHA" ] && [ "$NEW_SHA" != null ] || fail "proposal returned no commit: $PROPOSAL"
pass "agent created commit $NEW_SHA with trace IDs"

MR="$(mcp_call open_merge_request "$(jq -n --arg repo "$IMPL_ID" --arg branch "$BRANCH" --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" \
  '{repo_id:$repo,source_branch:$branch,target_branch:"main",title:"Enforce expired sessions — REQ-TRACE-SESSION-001",description:"Agent implementation is linked to the OpenSpec change and adopted task.",repository_change_id:$rc,agent_task_id:$task}')")" || fail "open_merge_request transport failed"
echo "$MR" >"$ARTIFACT_DIR/07-merge-request.json"
MR_ID="$(echo "$MR" | jq -r '.result.structuredContent.id')"
[ -n "$MR_ID" ] && [ "$MR_ID" != null ] || fail "MR returned no id: $MR"
pass "agent opened draft Merge Request $MR_ID with trace IDs"

TRACE_AFTER="$(mcp_call get_change_trace "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"traceable-session"}')")" || fail "get_change_trace after artifacts failed"
echo "$TRACE_AFTER" >"$ARTIFACT_DIR/08-trace-after-artifacts.json"
echo "$TRACE_AFTER" | jq -e --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg sha "$NEW_SHA" --arg mr "$MR_ID" '
  (.result.structuredContent.requirements | any(.[]; .requirement_key == "REQ-TRACE-SESSION-002"))
  and (.result.structuredContent.repositories | length == 1)
  and (.result.structuredContent.repositories[0].tasks | any(.[]; .id == $task))
  and ([.result.structuredContent.repositories[0].artifacts[] | select(.action == "propose_file_change" and .commit_sha == $sha and .repository_change_id == $rc and .agent_task_id == $task)] | length == 1)
  and ([.result.structuredContent.repositories[0].artifacts[] | select(.action == "open_merge_request" and .merge_request_id == $mr and .repository_change_id == $rc and .agent_task_id == $task)] | length == 1)
' >/dev/null || fail "trace does not contain factual commit and MR links"
pass "get_change_trace reconstructs requirement → task → commit → Merge Request"

# Negative ACL proof: temporarily deny the current subject direct repository
# reads while keeping its System-level read. The trace must still authorize
# the System but omit the unreadable repository group and its artifacts.
OWNER_SUB="$(curl -sf "$BASE/me" -H "Authorization: Bearer $OWNER_TOKEN" | jq -r '.subject')"
DENY_STATUS="$(curl -sS -o "$WORKDIR/deny-binding.json" -w '%{http_code}' -X POST "$BASE/repos/$IMPL_ID/role-bindings" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg subject "$OWNER_SUB" '{subject:$subject,role:"reader",effect:"deny"}')")"
[ "$DENY_STATUS" = 201 ] || fail "creating temporary ACL deny returned $DENY_STATUS: $(cat "$WORKDIR/deny-binding.json")"
DENY_BINDING_ID="$(jq -r '.id' "$WORKDIR/deny-binding.json")"
TRACE_ACL="$(mcp_call get_change_trace "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"traceable-session"}')")" || fail "get_change_trace ACL probe failed"
echo "$TRACE_ACL" >"$ARTIFACT_DIR/09-trace-acl-filtered.json"
echo "$TRACE_ACL" | jq -e '.result.structuredContent.repositories | length == 0' >/dev/null || fail "trace leaked an unreadable repository group"
pass "get_change_trace keeps the System visible but filters an unreadable repository"
curl -sf -X DELETE "$BASE/repos/$IMPL_ID/role-bindings/$DENY_BINDING_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null || fail "removing temporary ACL deny failed"
DENY_BINDING_ID=""

ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg repo "$IMPL_ID" '{repo_id:$repo,limit:20}')")" || fail "list_agent_activity transport failed"
echo "$ACTIVITY" >"$ARTIFACT_DIR/09-agent-activity.json"
echo "$ACTIVITY" | jq -e --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg sha "$NEW_SHA" --arg mr "$MR_ID" '
  any(.result.structuredContent.entries[]; .action == "propose_file_change" and .commit_sha == $sha and .repository_change_id == $rc and .agent_task_id == $task)
  and any(.result.structuredContent.entries[]; .action == "open_merge_request" and .merge_request_id == $mr and .repository_change_id == $rc and .agent_task_id == $task)
' >/dev/null || fail "agent activity did not expose artifact links"
pass "Agent Activity exposes the same commit/MR/task links"

jq -n --arg base "$BASE" --arg system "$SYSTEM_ID" --arg impl "$IMPL_ID" --arg spec "$SPEC_ID" \
  --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg sha "$NEW_SHA" --arg mr "$MR_ID" \
  '{scenario:"phase9e-traceability",status:"passed",system_id:$system,implementation_repo_id:$impl,spec_repo_id:$spec,repository_change_id:$rc,agent_task_id:$task,commit_sha:$sha,merge_request_id:$mr,urls:{trace:($base+"/systems/"+$system+"/spec/changes/traceable-session"),activity:($base+"/repos/"+$impl+"/agent-activity"),mr:($base+"/repos/"+$impl+"/merge-requests/"+$mr)}}' \
  >"$ARTIFACT_DIR/manifest.json"
jq -n --argjson passed "$PASS" '{scenario:"phase9e-traceability",status:"passed",passed:$passed,failed:0}' >"$ARTIFACT_DIR/result.json"
echo "Scenario complete: $PASS checks passed"
echo "Evidence: $ARTIFACT_DIR"
