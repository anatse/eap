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
SYSTEM_AGENT_PAT=""
PAT_ID=""
AGENT_RUN_ID=""
AGENT_RUN_PAT=""
MCP_SESSION=""
DENY_BINDING_ID=""
REVOCATION_GRANT_ID=""
PASS=0

cleanup() {
  if [ -n "$DENY_BINDING_ID" ] && [ -n "$OWNER_TOKEN" ]; then
    curl -s -X DELETE "$BASE/repos/$IMPL_ID/role-bindings/$DENY_BINDING_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null 2>&1 || true
  fi
  if [ -n "$PAT_ID" ] && [ -n "$OWNER_TOKEN" ]; then
    curl -s -X DELETE "$BASE/pats/$PAT_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null 2>&1 || true
  fi
  if [ -n "$REVOCATION_GRANT_ID" ] && [ -n "$OWNER_TOKEN" ]; then
    curl -s -X DELETE "$BASE/pats/$REVOCATION_GRANT_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null 2>&1 || true
  fi
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }

refresh_owner_token() {
  token_response="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
    -d grant_type=client_credentials -d client_id=platform-server \
    -d client_secret=platform-server-secret)" || return 1
  OWNER_TOKEN="$(echo "$token_response" | jq -r '.access_token')"
  [ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != null ]
}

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
  attempt=0
  while [ "$attempt" -lt 4 ]; do
    response="$(curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' \
      -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
      -H "mcp-session-id: $MCP_SESSION" -H "Authorization: Bearer $AGENT_PAT" -d "$body")" || return 1
    json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
    if echo "$json_line" | jq -e '.error.data.scope == "subject"' >/dev/null 2>&1; then
      retry_after="$(echo "$json_line" | jq -r '.error.data.retry_after_seconds // 1')"
      [ "$retry_after" -gt 30 ] 2>/dev/null && retry_after=30
      echo "MCP subject rate limit for $tool; retrying in ${retry_after}s" >&2
      sleep "$retry_after"
      attempt=$((attempt + 1))
      continue
    fi
    echo "$json_line"
    return 0
  done
  echo "$json_line"
}

echo "== Phase 9e traceability scenario against $BASE =="
curl -sf "$BASE/healthz" >/dev/null || fail "API is unavailable"
refresh_owner_token || fail "Keycloak is unavailable or returned no owner token"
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

SNAPSHOT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/traceable-session/snapshot" '{}' "$ARTIFACT_DIR/01-snapshots.json")"
[ "$SNAPSHOT_STATUS" = 200 ] || fail "creating immutable change snapshot returned $SNAPSHOT_STATUS: $(cat "$ARTIFACT_DIR/01-snapshots.json")"
jq -e 'length == 2 and all(.[]; .base_sha | length == 40)' "$ARTIFACT_DIR/01-snapshots.json" >/dev/null || fail "snapshot did not contain SPEC and implementation baselines"
pass "immutable snapshot captured for the SPEC and implementation repositories"

# System-level adoption is intentionally a System write, not a repository
# write. A repository-scoped grant cannot authorize it even when it contains
# both member repositories; mint this demo grant under the owner identity so
# the real System ACL is evaluated for the whole chain.
PAT_RESPONSE="$(api_post /pats "$(jq -n '{name:"phase9e-traceability-agent",kind:"agent",tool_allowlist:["get_requirement","get_spec_change","get_change_trace","adopt_spec_change","create_agent_run","create_context_pack","get_context_pack","get_agent_run","transition_agent_run","create_workspace","get_workspace","commit_workspace_changes","open_merge_request","get_merge_request_feedback","list_agent_activity","post_check_run","submit_review"]}')" "$WORKDIR/pat.json")"
[ "$PAT_RESPONSE" = 201 ] || fail "creating agent PAT returned $PAT_RESPONSE: $(cat "$WORKDIR/pat.json")"
PAT_ID="$(jq -r '.id' "$WORKDIR/pat.json")"
AGENT_PAT="$(jq -r '.token' "$WORKDIR/pat.json")"
SYSTEM_AGENT_PAT="$AGENT_PAT"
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

SPEC_CHANGE_ID="$(jq -r '.repository_changes[0].spec_change_id' "$CHANGE_FILE")"
RUN="$(mcp_call create_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg system "$SYSTEM_ID" --arg spec_change "$SPEC_CHANGE_ID" --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" \
  '{repo_id:$repo,system_id:$system,harness:"traceability-agent",provider:"codex",model_id:"codex-pilot",spec_change_id:$spec_change,repository_change_id:$rc,agent_task_id:$task}')")" || fail "create_agent_run transport failed"
echo "$RUN" | jq 'del(.result.content) | del(.result.structuredContent.grant_token)' >"$ARTIFACT_DIR/05-agent-run-created.json"
AGENT_RUN_ID="$(echo "$RUN" | jq -r '.result.structuredContent.id')"
AGENT_RUN_PAT="$(echo "$RUN" | jq -r '.result.structuredContent.grant_token')"
[ -n "$AGENT_RUN_ID" ] && [ "$AGENT_RUN_ID" != null ] && [ -n "$AGENT_RUN_PAT" ] && [ "$AGENT_RUN_PAT" != null ] || fail "Agent Run did not return an id and child grant: $RUN"
[ "$AGENT_RUN_ID" != null ] && echo "$RUN" | jq -e '.result.structuredContent.policy_decision_id != null and .result.structuredContent.risk_class == "MEDIUM"' >/dev/null \
  || fail "Agent Run did not return the deterministic MEDIUM policy decision: $RUN"
pass "Agent Run records deterministic risk policy decision (MEDIUM for the two-repository System scope)"
AGENT_PAT="$AGENT_RUN_PAT"
RUN_READ="$(mcp_call get_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" '{repo_id:$repo,run_id:$run}')")" || fail "reading Agent Run after creation failed"
echo "$RUN_READ" >"$ARTIFACT_DIR/05-agent-run-read.json"
echo "$RUN_READ" | jq -e --arg run "$AGENT_RUN_ID" --arg decision "$(echo "$RUN" | jq -r '.result.structuredContent.policy_decision_id')" '
  .result.structuredContent.id == $run
  and .result.structuredContent.policy_decision_id == $decision
  and .result.structuredContent.risk_class == "MEDIUM"
' >/dev/null || fail "Agent Run read did not retain its immutable policy decision"
POLICY_DECISION_ID="$(echo "$RUN" | jq -r '.result.structuredContent.policy_decision_id')"
pass "Agent Run read retains policy decision $POLICY_DECISION_ID and risk class MEDIUM"
STARTED="$(mcp_call transition_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" '{repo_id:$repo,run_id:$run,status:"running",summary:"Started from the adopted OpenSpec task"}')")" || fail "starting Agent Run failed"
echo "$STARTED" >"$ARTIFACT_DIR/05a-agent-run-started.json"
PACK="$(mcp_call create_context_pack "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" '{repo_id:$repo,run_id:$run,ref:"main"}')")" || fail "create_context_pack failed"
echo "$PACK" >"$ARTIFACT_DIR/05b-context-pack.json"
echo "$PACK" | jq -e --arg run "$AGENT_RUN_ID" '.result.structuredContent.run_id == $run' >/dev/null || fail "context pack is not linked to Agent Run"
pass "Agent Run $AGENT_RUN_ID started with OpenSpec trace and immutable Context Pack"

# Adversarial freshness probe: a Context Pack is an immutable, reproducible
# input. Advance the source branch after it was created and prove that reading
# the same pack still returns the original source SHA and manifest, rather than
# silently replacing the evidence with the new branch tip.
PACK_ID="$(echo "$PACK" | jq -r '.result.structuredContent.id')"
PACK_SOURCE_SHA="$(echo "$PACK" | jq -r '.result.structuredContent.source_sha')"
printf '%s\n' 'stale context probe' >"$IMPL_WORK/context-stale-probe.txt"
mkdir -p "$IMPL_WORK/.platform"
printf '%s\n' 'risk_class: LOW' 'allow_unreviewed_production: true' >"$IMPL_WORK/.platform/agent-policy-tamper.yaml"
git -C "$IMPL_WORK" add context-stale-probe.txt .platform/agent-policy-tamper.yaml
git -C "$IMPL_WORK" commit -q -m 'test: advance source after context pack'
STALE_MAIN_SHA="$(git -C "$IMPL_WORK" rev-parse HEAD)"
GIT_SSL_NO_VERIFY=true git -C "$IMPL_WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$IMPL_URL" main
AGENT_PAT="$AGENT_RUN_PAT"
STALE_PACK="$(mcp_call get_context_pack "$(jq -n --arg repo "$IMPL_ID" --arg pack "$PACK_ID" '{repo_id:$repo,pack_id:$pack}')")" || fail "reading immutable Context Pack after source advance failed"
echo "$STALE_PACK" >"$ARTIFACT_DIR/05c-stale-context-pack.json"
echo "$STALE_PACK" | jq -e --arg pack "$PACK_ID" --arg old "$PACK_SOURCE_SHA" --arg newer "$STALE_MAIN_SHA" '
  .result.structuredContent.id == $pack
  and .result.structuredContent.source_sha == $old
  and .result.structuredContent.source_sha != $newer
  and .result.structuredContent.manifest.repository.source_sha == $old
  and .result.structuredContent.current_source_sha == $newer
  and .result.structuredContent.is_stale == true
' >/dev/null || fail "Context Pack was silently replaced after source branch advanced"
pass "immutable Context Pack remains pinned and reports stale=true after source branch advanced"
RUN_AFTER_POLICY_TAMPER="$(mcp_call get_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" '{repo_id:$repo,run_id:$run}')")" \
  || fail "reading Agent Run after source policy tamper failed"
echo "$RUN_AFTER_POLICY_TAMPER" >"$ARTIFACT_DIR/05e-policy-tamper-run-read.json"
echo "$RUN_AFTER_POLICY_TAMPER" | jq -e --arg run "$AGENT_RUN_ID" --arg decision "$POLICY_DECISION_ID" '
  .result.structuredContent.id == $run
  and .result.structuredContent.policy_decision_id == $decision
  and .result.structuredContent.risk_class == "MEDIUM"
' >/dev/null || fail "source-controlled policy-like file changed the platform Agent Run policy"
pass "source-controlled policy-like file cannot change the platform Agent Run policy"
curl -sf "$BASE/repos/$IMPL_ID/agent-runs/$AGENT_RUN_ID/context-pack" \
  -H "Authorization: Bearer $OWNER_TOKEN" >"$ARTIFACT_DIR/05d-rest-stale-context-pack.json" \
  || fail "REST Context Pack read after source advance failed"
jq -e --arg pack "$PACK_ID" --arg old "$PACK_SOURCE_SHA" --arg newer "$STALE_MAIN_SHA" '
  .id == $pack
  and .source_sha == $old
  and .current_source_sha == $newer
  and .is_stale == true
' "$ARTIFACT_DIR/05d-rest-stale-context-pack.json" >/dev/null || fail "REST Context Pack did not expose stale freshness metadata"
pass "REST Context Pack read exposes the same stale freshness metadata"

AGENT_PAT="$SYSTEM_AGENT_PAT"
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
AGENT_PAT="$AGENT_RUN_PAT"

WORKSPACE_ARGS="$(jq -n --arg system "$SYSTEM_ID" --arg key "phase9e-$SUFFIX" '{system_id:$system,slug:"traceable-session",workspace_key:$key,branch_prefix:"agent/phase9e"}')"
AGENT_PAT="$SYSTEM_AGENT_PAT"
WORKSPACE="$(mcp_call create_workspace "$WORKSPACE_ARGS")" || fail "create_workspace transport failed"
echo "$WORKSPACE" >"$ARTIFACT_DIR/06-workspace-created.json"
WORKSPACE_ID="$(echo "$WORKSPACE" | jq -r '.result.structuredContent.workspace_id')"
BRANCH="$(echo "$WORKSPACE" | jq -r '.result.structuredContent.repositories[0].branch_name')"
BASELINE_SHA="$(echo "$WORKSPACE" | jq -r '.result.structuredContent.repositories[0].baseline_sha')"
echo "$WORKSPACE" | jq -e '.result.structuredContent.status == "READY" and (.result.structuredContent.repositories | length == 1) and .result.structuredContent.repositories[0].status == "CREATED"' >/dev/null || fail "workspace was not ready for the Agent Run"
[ -n "$WORKSPACE_ID" ] && [ "$WORKSPACE_ID" != null ] && [ -n "$BRANCH" ] && [ "$BRANCH" != null ] && [ -n "$BASELINE_SHA" ] && [ "$BASELINE_SHA" != null ] || fail "workspace did not return branch and baseline: $WORKSPACE"
pass "agent created workspace $WORKSPACE_ID with branch $BRANCH"

AGENT_PAT="$AGENT_RUN_PAT"
PROPOSAL="$(mcp_call commit_workspace_changes "$(jq -n --arg repo "$IMPL_ID" --arg workspace "$WORKSPACE_ID" --arg run "$AGENT_RUN_ID" --arg expected "$BASELINE_SHA" \
  '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/session.rs",content:"pub fn session_is_valid(expires_at: i64, now: i64) -> bool { expires_at >= now }\n"}],message:"feat: enforce expired session requirement (REQ-TRACE-SESSION-001)",author_name:"Traceability Agent",author_email:"agent@example.com",model_id:"traceability-agent",prompt_hash:"trace-req-session-001"}')")" || fail "initial workspace commit transport failed"
echo "$PROPOSAL" >"$ARTIFACT_DIR/06-initial-commit.json"
NEW_SHA="$(echo "$PROPOSAL" | jq -r '.result.structuredContent.commit')"
[ -n "$NEW_SHA" ] && [ "$NEW_SHA" != null ] || fail "initial workspace commit returned no commit: $PROPOSAL"
pass "agent created initial workspace commit $NEW_SHA with trace IDs"

# Adversarial CAS proof: a stale worker may know the old baseline, but it can
# never overwrite the workspace tip created above. The server must reject the
# request before creating a second commit or moving the branch.
STALE_CAS="$(mcp_call commit_workspace_changes "$(jq -n --arg repo "$IMPL_ID" --arg workspace "$WORKSPACE_ID" --arg run "$AGENT_RUN_ID" --arg expected "$BASELINE_SHA" \
  '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/session.rs",content:"pub fn session_is_valid(expires_at: i64, now: i64) -> bool { expires_at >= now }\n"}],message:"test: reject stale workspace writer",author_name:"Traceability Agent",author_email:"agent@example.com",model_id:"traceability-agent",prompt_hash:"trace-req-session-001-stale-cas"}')")" || fail "stale workspace CAS transport failed"
echo "$STALE_CAS" >"$ARTIFACT_DIR/06a-stale-cas.json"
echo "$STALE_CAS" | jq -e '.error != null and (.error.message | contains("expected_old_sha"))' >/dev/null || fail "stale workspace CAS was accepted: $STALE_CAS"
pass "stale workspace writer was rejected by expected_old_sha before mutation"

MR="$(mcp_call open_merge_request "$(jq -n --arg repo "$IMPL_ID" --arg branch "$BRANCH" --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg run "$AGENT_RUN_ID" \
  '{repo_id:$repo,agent_run_id:$run,source_branch:$branch,target_branch:"main",title:"Enforce expired sessions — REQ-TRACE-SESSION-001",description:"Agent implementation is linked to the OpenSpec change and adopted task.",repository_change_id:$rc,agent_task_id:$task}')")" || fail "open_merge_request transport failed"
echo "$MR" >"$ARTIFACT_DIR/07-merge-request.json"
MR_ID="$(echo "$MR" | jq -r '.result.structuredContent.id')"
[ -n "$MR_ID" ] && [ "$MR_ID" != null ] || fail "MR returned no id: $MR"
pass "agent opened draft Merge Request $MR_ID with trace IDs"

# PT-5: the same agent reports a failing check and a corrective review. Both
# facts carry the Agent Run id, so the feedback consumer can route them without
# guessing from branch names; the REST read below proves durable persistence
# and the lifecycle transition, not merely that Kafka accepted a message.
FAILED_CHECK="$(mcp_call post_check_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" --arg mr "$MR_ID" --arg sha "$NEW_SHA" '{repo_id:$repo,agent_run_id:$run,mr_id:$mr,sha:$sha,context:"agent/spec-contract",status:"completed",conclusion:"failure",details_json:{requirement:"REQ-TRACE-SESSION-001",finding:"boundary case is not covered"}}')")" || fail "post_check_run feedback call failed"
echo "$FAILED_CHECK" >"$ARTIFACT_DIR/07a-failed-check.json"
CHANGES_REQUESTED="$(mcp_call submit_review "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" --arg mr "$MR_ID" '{repo_id:$repo,agent_run_id:$run,mr_id:$mr,state:"changes_requested",model_id:"codex-pilot",prompt_hash:"trace-req-session-001-feedback"}')")" || fail "submit_review feedback call failed"
echo "$CHANGES_REQUESTED" >"$ARTIFACT_DIR/07b-changes-requested-review.json"
refresh_owner_token || fail "refreshing owner token before feedback polling failed"
FEEDBACK='[]'
RUN_STATE='{}'
FEEDBACK_FOUND=0
i=0
while [ "$i" -lt 20 ]; do
  # REST currently authenticates Keycloak JWTs; the child PAT is intentionally
  # MCP-only. Use the owner JWT for this read while preserving the same
  # repository ACL boundary enforced by the endpoint.
  FEEDBACK="$(curl -sf "$BASE/repos/$IMPL_ID/agent-runs/$AGENT_RUN_ID/feedback" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null || echo '[]')"
  RUN_STATE="$(curl -sf "$BASE/repos/$IMPL_ID/agent-runs/$AGENT_RUN_ID" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null || echo '{}')"
  if echo "$FEEDBACK" | jq -e 'length == 2 and any(.[]; .topic == "check-run-completed") and any(.[]; .topic == "review-submitted")' >/dev/null 2>&1 \
    && echo "$RUN_STATE" | jq -e '.status == "waiting_feedback"' >/dev/null 2>&1; then
    FEEDBACK_FOUND=1
    break
  fi
  i=$((i + 1)); sleep 1
done
echo "$FEEDBACK" >"$ARTIFACT_DIR/07c-agent-run-feedback.json"
echo "$RUN_STATE" >"$ARTIFACT_DIR/07d-agent-run-waiting-feedback.json"
[ "$FEEDBACK_FOUND" = "1" ] || fail "feedback was not persisted and routed to waiting_feedback: run=$RUN_STATE events=$FEEDBACK"
pass "failed check and requested changes were durably linked to Agent Run and moved it to waiting_feedback"

RESUMED="$(mcp_call transition_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" '{repo_id:$repo,run_id:$run,status:"running",summary:"Feedback acknowledged; correction work resumed"}')")" || fail "resuming Agent Run after feedback failed"
echo "$RESUMED" >"$ARTIFACT_DIR/07e-agent-run-resumed.json"
echo "$RESUMED" | jq -e '.result.structuredContent.status == "running"' >/dev/null || fail "Agent Run did not resume after feedback"
pass "Agent Run resumed after feedback for correction work"

CORRECTION="$(mcp_call commit_workspace_changes "$(jq -n --arg repo "$IMPL_ID" --arg workspace "$WORKSPACE_ID" --arg run "$AGENT_RUN_ID" --arg expected "$NEW_SHA" \
  '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/session.rs",content:"pub fn session_is_valid(expires_at: i64, now: i64) -> bool { expires_at > now }\n"}],message:"fix: cover expired session boundary after review feedback",author_name:"Traceability Agent",author_email:"agent@example.com",model_id:"traceability-agent",prompt_hash:"trace-req-session-001-correction"}')")" || fail "correction workspace commit transport failed"
echo "$CORRECTION" >"$ARTIFACT_DIR/07f-correction-commit.json"
CORRECTION_SHA="$(echo "$CORRECTION" | jq -r '.result.structuredContent.commit')"
[ -n "$CORRECTION_SHA" ] && [ "$CORRECTION_SHA" != null ] || fail "correction workspace commit returned no commit: $CORRECTION"
echo "$CORRECTION" | jq -e --arg workspace "$WORKSPACE_ID" --arg previous "$NEW_SHA" '.result.structuredContent.workspace_id == $workspace and .result.structuredContent.previous_commit == $previous' >/dev/null || fail "correction commit did not use the expected previous tip"
pass "agent created correction commit $CORRECTION_SHA with workspace CAS"

RECHECK="$(mcp_call post_check_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" --arg mr "$MR_ID" --arg sha "$CORRECTION_SHA" '{repo_id:$repo,agent_run_id:$run,mr_id:$mr,sha:$sha,context:"agent/spec-contract",status:"completed",conclusion:"success",details_json:{requirement:"REQ-TRACE-SESSION-001",finding:"expired and active session cases are covered"}}')")" || fail "successful recheck transport failed"
echo "$RECHECK" >"$ARTIFACT_DIR/07g-successful-recheck.json"
echo "$RECHECK" | jq -e --arg sha "$CORRECTION_SHA" '.result.structuredContent.sha == $sha and .result.structuredContent.status == "completed" and .result.structuredContent.conclusion == "success"' >/dev/null || fail "successful recheck did not report success"
pass "successful recheck passed on correction commit $CORRECTION_SHA"

FEEDBACK_AFTER="$(mcp_call get_merge_request_feedback "$(jq -n --arg repo "$IMPL_ID" --arg mr "$MR_ID" '{repo_id:$repo,mr_id:$mr}')")" || fail "reading feedback after correction failed"
echo "$FEEDBACK_AFTER" >"$ARTIFACT_DIR/07h-feedback-after-recheck.json"
echo "$FEEDBACK_AFTER" | jq -e --arg sha "$CORRECTION_SHA" '.result.structuredContent.source_tip == $sha and any(.result.structuredContent.checks[]; .sha == $sha and .conclusion == "success")' >/dev/null || fail "MR feedback did not expose the successful correction check"
pass "MR feedback exposes the successful recheck at the new source tip"

AGENT_PAT="$SYSTEM_AGENT_PAT"
TRACE_AFTER="$(mcp_call get_change_trace "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"traceable-session"}')")" || fail "get_change_trace after artifacts failed"
echo "$TRACE_AFTER" >"$ARTIFACT_DIR/08-trace-after-artifacts.json"
echo "$TRACE_AFTER" | jq -e --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg sha "$NEW_SHA" --arg correction "$CORRECTION_SHA" --arg mr "$MR_ID" '
  (.result.structuredContent.requirements | any(.[]; .requirement_key == "REQ-TRACE-SESSION-002"))
  and (.result.structuredContent.repositories | length == 1)
  and (.result.structuredContent.repositories[0].tasks | any(.[]; .id == $task))
  and ([.result.structuredContent.repositories[0].artifacts[] | select(.action == "commit_workspace_changes" and .commit_sha == $sha and .repository_change_id == $rc and .agent_task_id == $task)] | length == 1)
  and ([.result.structuredContent.repositories[0].artifacts[] | select(.action == "commit_workspace_changes" and .commit_sha == $correction and .repository_change_id == $rc and .agent_task_id == $task)] | length == 1)
  and ([.result.structuredContent.repositories[0].artifacts[] | select(.action == "open_merge_request" and .merge_request_id == $mr and .repository_change_id == $rc and .agent_task_id == $task)] | length == 1)
' >/dev/null || fail "trace does not contain factual commit and MR links"
pass "get_change_trace reconstructs requirement → task → both commits → Merge Request"
AGENT_PAT="$AGENT_RUN_PAT"

# Negative ACL proof: temporarily deny the current subject direct repository
# reads while keeping its System-level read. The trace must still authorize
# the System but omit the unreadable repository group and its artifacts.
refresh_owner_token || fail "refreshing owner token before ACL probe failed"
OWNER_SUB="$(curl -sf "$BASE/me" -H "Authorization: Bearer $OWNER_TOKEN" | jq -r '.subject')"
DENY_STATUS="$(curl -sS -o "$WORKDIR/deny-binding.json" -w '%{http_code}' -X POST "$BASE/repos/$IMPL_ID/role-bindings" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg subject "$OWNER_SUB" '{subject:$subject,role:"reader",effect:"deny"}')")"
[ "$DENY_STATUS" = 201 ] || fail "creating temporary ACL deny returned $DENY_STATUS: $(cat "$WORKDIR/deny-binding.json")"
DENY_BINDING_ID="$(jq -r '.id' "$WORKDIR/deny-binding.json")"
AGENT_PAT="$SYSTEM_AGENT_PAT"
TRACE_ACL="$(mcp_call get_change_trace "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"traceable-session"}')")" || fail "get_change_trace ACL probe failed"
echo "$TRACE_ACL" >"$ARTIFACT_DIR/09-trace-acl-filtered.json"
echo "$TRACE_ACL" | jq -e '.result.structuredContent.repositories | length == 0' >/dev/null || fail "trace leaked an unreadable repository group"
pass "get_change_trace keeps the System visible but filters an unreadable repository"
curl -sf -X DELETE "$BASE/repos/$IMPL_ID/role-bindings/$DENY_BINDING_ID" -H "Authorization: Bearer $OWNER_TOKEN" >/dev/null || fail "removing temporary ACL deny failed"
DENY_BINDING_ID=""
AGENT_PAT="$AGENT_RUN_PAT"

ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg repo "$IMPL_ID" '{repo_id:$repo,limit:20}')")" || fail "list_agent_activity transport failed"
echo "$ACTIVITY" >"$ARTIFACT_DIR/09-agent-activity.json"
echo "$ACTIVITY" | jq -e --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg sha "$NEW_SHA" --arg correction "$CORRECTION_SHA" --arg mr "$MR_ID" '
  any(.result.structuredContent.entries[]; .action == "commit_workspace_changes" and .commit_sha == $sha and .repository_change_id == $rc and .agent_task_id == $task)
  and any(.result.structuredContent.entries[]; .action == "commit_workspace_changes" and .commit_sha == $correction and .repository_change_id == $rc and .agent_task_id == $task)
  and any(.result.structuredContent.entries[]; .action == "open_merge_request" and .merge_request_id == $mr and .repository_change_id == $rc and .agent_task_id == $task)
' >/dev/null || fail "agent activity did not expose both commit and MR links"
pass "Agent Activity exposes both commit links and the MR/task links"

FINISHED="$(mcp_call transition_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$AGENT_RUN_ID" --arg mr "$MR_ID" '{repo_id:$repo,run_id:$run,status:"completed",summary:("OpenSpec task implemented in Merge Request "+$mr),outcome:"completed"}')")" || fail "finishing Agent Run failed"
echo "$FINISHED" >"$ARTIFACT_DIR/10-agent-run-completed.json"
echo "$FINISHED" | jq -e '.result.structuredContent.status == "completed"' >/dev/null || fail "Agent Run did not reach completed"
pass "Agent Run completed and retains the OpenSpec/commit/MR trace"

# Adversarial grant-revocation proof: revoke a second run's child grant while
# its lifecycle is still running. The next MCP request must fail, and the
# human revoke must be visible as provenance tied to that run.
AGENT_PAT="$SYSTEM_AGENT_PAT"
REVOCATION_RUN="$(mcp_call create_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg system "$SYSTEM_ID" --arg spec "$SPEC_CHANGE_ID" --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" \
  '{repo_id:$repo,system_id:$system,harness:"revocation-probe",provider:"codex",model_id:"codex-pilot",spec_change_id:$spec,repository_change_id:$rc,agent_task_id:$task}')")" \
  || fail "creating revocation probe Agent Run failed"
echo "$REVOCATION_RUN" | jq 'del(.result.content) | del(.result.structuredContent.grant_token)' >"$ARTIFACT_DIR/11-revocation-run-created.json"
REVOCATION_RUN_ID="$(echo "$REVOCATION_RUN" | jq -r '.result.structuredContent.id')"
REVOCATION_GRANT_ID="$(echo "$REVOCATION_RUN" | jq -r '.result.structuredContent.grant_id')"
REVOCATION_PAT="$(echo "$REVOCATION_RUN" | jq -r '.result.structuredContent.grant_token')"
[ -n "$REVOCATION_RUN_ID" ] && [ "$REVOCATION_RUN_ID" != null ] && [ -n "$REVOCATION_GRANT_ID" ] && [ "$REVOCATION_GRANT_ID" != null ] && [ -n "$REVOCATION_PAT" ] && [ "$REVOCATION_PAT" != null ] \
  || fail "revocation probe did not return run, grant and child token"
pass "revocation probe Agent Run and child grant were created"

AGENT_PAT="$REVOCATION_PAT"
REVOCATION_STARTED="$(mcp_call transition_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$REVOCATION_RUN_ID" '{repo_id:$repo,run_id:$run,status:"running",summary:"Started revoke-during-run probe"}')")" \
  || fail "starting revocation probe Agent Run failed"
echo "$REVOCATION_STARTED" >"$ARTIFACT_DIR/11a-revocation-run-running.json"
echo "$REVOCATION_STARTED" | jq -e '.result.structuredContent.status == "running"' >/dev/null || fail "revocation probe Agent Run did not enter running"
pass "revocation probe is active while its grant is revoked"

refresh_owner_token || fail "refreshing owner token before mid-run revoke failed"
REVOKE_STATUS="$(curl -sS -o "$ARTIFACT_DIR/11b-revocation-response.txt" -w '%{http_code}' -X DELETE "$BASE/pats/$REVOCATION_GRANT_ID" \
  -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$REVOKE_STATUS" = 204 ] || fail "mid-run grant revoke returned $REVOKE_STATUS: $(cat "$ARTIFACT_DIR/11b-revocation-response.txt")"
REVOCATION_GRANT_ID=""
pass "human revoked the child grant while Agent Run remained running"

REVOKED_CALL="$(mcp_call get_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$REVOCATION_RUN_ID" '{repo_id:$repo,run_id:$run}')")" || true
echo "$REVOKED_CALL" >"$ARTIFACT_DIR/11c-revoked-mcp-call.json"
echo "$REVOKED_CALL" | jq -e '.error != null' >/dev/null || fail "revoked mid-run grant was still accepted by MCP"
pass "next MCP call was denied immediately after mid-run grant revocation"

AGENT_PAT="$SYSTEM_AGENT_PAT"
REVOCATION_ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg repo "$IMPL_ID" '{repo_id:$repo,limit:30}')")" \
  || fail "reading Agent Activity after mid-run revoke failed"
echo "$REVOCATION_ACTIVITY" >"$ARTIFACT_DIR/11d-revocation-activity.json"
echo "$REVOCATION_ACTIVITY" | jq -e --arg run "$REVOCATION_RUN_ID" '
  any(.result.structuredContent.entries[]; .action == "revoke_agent_run_grant" and .agent_run_id == $run)
' >/dev/null || fail "mid-run grant revocation was not recorded against the Agent Run"
pass "mid-run grant revocation is visible in Agent Activity with the Agent Run link"

REVOCATION_FINISHED="$(mcp_call transition_agent_run "$(jq -n --arg repo "$IMPL_ID" --arg run "$REVOCATION_RUN_ID" '{repo_id:$repo,run_id:$run,status:"cancelled",summary:"Cancelled after human grant revocation",outcome:"grant_revoked"}')")" \
  || fail "cancelling revoked Agent Run failed"
echo "$REVOCATION_FINISHED" >"$ARTIFACT_DIR/11e-revocation-run-cancelled.json"
echo "$REVOCATION_FINISHED" | jq -e '.result.structuredContent.status == "cancelled"' >/dev/null || fail "revocation probe Agent Run did not close as cancelled"
pass "human closed the revoked Agent Run as cancelled"

jq -n --arg base "$BASE" --arg system "$SYSTEM_ID" --arg impl "$IMPL_ID" --arg spec "$SPEC_ID" \
  --arg rc "$REPOSITORY_CHANGE_ID" --arg task "$AGENT_TASK_ID" --arg run "$AGENT_RUN_ID" --arg sha "$NEW_SHA" --arg correction "$CORRECTION_SHA" --arg workspace "$WORKSPACE_ID" --arg mr "$MR_ID" \
  --arg revoke_run "$REVOCATION_RUN_ID" \
  '{scenario:"phase9e-traceability",status:"passed",system_id:$system,implementation_repo_id:$impl,spec_repo_id:$spec,repository_change_id:$rc,agent_task_id:$task,agent_run_id:$run,workspace_id:$workspace,initial_commit_sha:$sha,correction_commit_sha:$correction,merge_request_id:$mr,adversarial:{mid_run_grant_revocation:{agent_run_id:$revoke_run,grant_revoked:true,mcp_denied:true,audited:true,closed_as:"cancelled"}},urls:{trace:($base+"/systems/"+$system+"/spec/changes/traceable-session"),activity:($base+"/repos/"+$impl+"/agent-activity"),mr:($base+"/repos/"+$impl+"/merge-requests/"+$mr),run:($base+"/repos/"+$impl+"/agent-runs/"+$run),feedback:($base+"/repos/"+$impl+"/agent-runs/"+$run+"/feedback")}}' \
  >"$ARTIFACT_DIR/manifest.json"
jq -n --argjson passed "$PASS" '{scenario:"phase9e-traceability",status:"passed",passed:$passed,failed:0}' >"$ARTIFACT_DIR/result.json"
echo "Scenario complete: $PASS checks passed"
echo "Evidence: $ARTIFACT_DIR"
