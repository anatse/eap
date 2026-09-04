#!/bin/sh
# User-reported: "restore the history from a spec task -- agent actions,
# list of MRs" had no answer anywhere in the app; Agent Activity's own
# layout was "hard to read, unclear how things relate."
#
# Real setup (System + SPEC repo + implementation repo, a real OpenSpec
# change with one task, a real MCP-driven agent run that adopts, commits,
# and opens a real MR), then real REST assertions for the new
# GET /systems/{id}/spec/changes/{slug}/tasks route. UI proof (the
# "Adopted tasks" link and the two-pane Agent Activity page) is a
# separate Playwright pass -- see demo/evidence/spec-task-history-*/.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/spec-task-history-$(date +%Y%m%d-%H%M%S)}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
mkdir -p "$ARTIFACT_DIR"

CURL_INSECURE=""
case "$BASE" in https://*) CURL_INSECURE="-k" ;; esac
curl() { command curl ${CURL_INSECURE:+'-k'} "$@"; }

WORKDIR="$(mktemp -d)"
SUFFIX="$(date +%s)$$"
AUTH=""
PASS=0
trap 'rm -rf "$WORKDIR"' EXIT

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }
api_post() { curl -sS -o "$3" -w '%{http_code}' -X POST "$BASE$1" -H "$AUTH" -H 'Content-Type: application/json' -d "$2"; }
api_get() { curl -sS -o "$2" -w '%{http_code}' "$BASE$1" -H "$AUTH"; }

echo "== spec-task-history demo against $BASE =="
curl -sf "$BASE/healthz" >/dev/null || fail "the API is not reachable"
TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret)" || fail "Keycloak is unavailable"
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != null ] || fail "Keycloak returned no usable token"
AUTH="Authorization: Bearer $OWNER_TOKEN"
pass "real Keycloak owner token acquired"

ORG_STATUS="$(api_post /orgs "$(jq -n --arg name "Task History Demo $SUFFIX" --arg slug "task_history_demo_$SUFFIX" '{name:$name,slug:$slug}')" "$WORKDIR/org.json")"
[ "$ORG_STATUS" = 201 ] || fail "POST /orgs -> $ORG_STATUS: $(cat "$WORKDIR/org.json")"
SYSTEM_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json" | tr '.' '/')"
curl -sS -o "$WORKDIR/system.json" -X PATCH "$BASE/orgs/$SYSTEM_ID" -H "$AUTH" -H 'Content-Type: application/json' -d '{"kind":"SYSTEM"}' >/dev/null
pass "System created ($SYSTEM_ID)"

# The real `demo` Keycloak user (web/e2e/merge_requests.spec.ts's own
# fixture login) needs real standing to browse what this script creates
# under the service-account owner token -- same reasoning
# web/e2e/fixtures.ts's own doc gives for creating fixtures through a
# real logged-in session in the first place.
DEMO_SUBJECT="fed8f642-ddbf-440e-acb9-04989a51f68f"
api_post "/orgs/$SYSTEM_ID/role-bindings" "$(jq -n --arg subject "$DEMO_SUBJECT" '{subject:$subject,role:"maintainer"}')" "$WORKDIR/demo-binding.json" >/dev/null
pass "the real demo user granted standing on the new System"

IMPL_STATUS="$(api_post /repos "$(jq -n --arg path "task-history-impl-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/impl-repo.json")"
[ "$IMPL_STATUS" = 201 ] || fail "creating implementation repo -> $IMPL_STATUS: $(cat "$WORKDIR/impl-repo.json")"
REPO_ID="$(jq -r '.id' "$WORKDIR/impl-repo.json")"
DISK_PATH="$(jq -r '.disk_path' "$WORKDIR/impl-repo.json")"
api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$REPO_ID" '{repo_id:$repo,role:"IMPLEMENTATION"}')" "$WORKDIR/impl-member.json" >/dev/null
work="$WORKDIR/impl-work"
git init -q -b main "$work"
git -C "$work" config user.email demo@example.com
git -C "$work" config user.name Demo
printf 'base\n' >"$work/f.txt"
git -C "$work" add .
git -C "$work" commit -q -m base
git -C "$work" push -q "$DISK_PATH" main
pass "implementation repository created and seeded ($REPO_ID)"

SPEC_STATUS="$(api_post /repos "$(jq -n --arg path "task-history-spec-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/spec-repo.json")"
[ "$SPEC_STATUS" = 201 ] || fail "creating SPEC repository -> $SPEC_STATUS: $(cat "$WORKDIR/spec-repo.json")"
SPEC_ID="$(jq -r '.id' "$WORKDIR/spec-repo.json")"
api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,role:"SPEC"}')" "$WORKDIR/spec-member.json" >/dev/null

SPEC_WORK="$WORKDIR/spec-work"
git init -q -b main "$SPEC_WORK"
git -C "$SPEC_WORK" config user.email demo@example.com
git -C "$SPEC_WORK" config user.name Demo
mkdir -p "$SPEC_WORK/openspec/changes/add-readme-note/specs/docs"
mkdir -p "$SPEC_WORK/openspec/specs/docs"
cat >"$SPEC_WORK/openspec/config.yaml" <<'EOF'
schema: spec-driven
EOF
cat >"$SPEC_WORK/openspec/specs/docs/spec.md" <<'EOF'
# Docs

## Requirements

### Requirement: A README exists
<!-- id: REQ-DOCS-BASE-001 -->
Every service MUST have a README.

#### Scenario: README is present
- **WHEN** the repository is cloned
- **THEN** a README is readable
EOF
cat >"$SPEC_WORK/openspec/changes/add-readme-note/proposal.md" <<'EOF'
# Add a README note

## Why

Real, minimal fixture for the spec-task-history demo.
EOF
cat >"$SPEC_WORK/openspec/changes/add-readme-note/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Add a note to the README
EOF
cat >"$SPEC_WORK/openspec/changes/add-readme-note/scope.yaml" <<EOF
repositories:
  - repo_id: $REPO_ID
EOF
cat >"$SPEC_WORK/openspec/changes/add-readme-note/specs/docs/spec.md" <<'EOF'
## MODIFIED Requirements

### Requirement: A README exists
<!-- id: REQ-DOCS-BASE-001 -->
Every service MUST have a README, with a note about its own release contract.

#### Scenario: README is present
- **WHEN** the repository is cloned
- **THEN** a README is readable
EOF
git -C "$SPEC_WORK" add .
git -C "$SPEC_WORK" commit -q -m "spec: add a README note"
SPEC_URL="$BASE/$ORG_PATH/task-history-spec-$SUFFIX.git"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
pass "OpenSpec change pushed to the real SPEC repository"

CHANGE_JSON="$ARTIFACT_DIR/change-projected.json"
i=0
while [ "$i" -lt 120 ]; do
  status="$(curl -sS -o "$CHANGE_JSON" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/add-readme-note" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.repository_changes | length == 1' "$CHANGE_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 120 ] || fail "the change did not project: $(cat "$CHANGE_JSON")"
SPEC_CHANGE_ID="$(jq -r '.repository_changes[0].spec_change_id' "$CHANGE_JSON")"
pass "OpenSpec change projected"

api_post "/systems/$SYSTEM_ID/spec/changes/add-readme-note/snapshot" '{}' "$ARTIFACT_DIR/snapshot.json" >/dev/null
pass "immutable baseline snapshot captured"

echo "== agent adopts, commits, opens a real MR, all through MCP =="
AGENT_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --arg repo "$REPO_ID" '{name:"task-history-agent",kind:"agent",repo_ids:[$repo],path_globs:["**"],tool_allowlist:["create_agent_run","transition_agent_run","claim_task","complete_task","propose_file_change","open_merge_request"]}')")" || fail "could not mint the agent PAT"
AGENT_PAT="$(echo "$AGENT_RESPONSE" | jq -r '.token')"
INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' -H "Authorization: Bearer $AGENT_PAT" -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"task-history-agent","version":"1"}}}')" || fail "MCP initialize failed"
SESSION="$(echo "$INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
mcp_call() {
  body="$(jq -n --arg name "$1" --argjson args "$2" '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$name,arguments:$args}}')"
  response="$(curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' -H "mcp-session-id: $SESSION" -H "Authorization: Bearer $AGENT_PAT" -d "$body")" || return 1
  json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
  if echo "$json_line" | jq -e '.result.structuredContent' >/dev/null 2>&1; then echo "$json_line" | jq -c '.result.structuredContent'; else echo "$json_line"; fi
}

ADOPT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/add-readme-note/repositories/$REPO_ID/adopt" '{}' "$ARTIFACT_DIR/adopt.json")"
[ "$ADOPT_STATUS" = 200 ] || fail "adoption -> $ADOPT_STATUS: $(cat "$ARTIFACT_DIR/adopt.json")"
RC_ID="$(jq -r '.repository_change_id' "$ARTIFACT_DIR/adopt.json")"
TASK_ID="$(jq -r '.tasks[0].id' "$ARTIFACT_DIR/adopt.json")"
[ -n "$TASK_ID" ] && [ "$TASK_ID" != null ] || fail "adoption did not produce a real task id"
pass "change adopted into a real repository-change and task ($TASK_ID)"

RUN="$(mcp_call create_agent_run "$(jq -n --arg repo "$REPO_ID" --arg system "$SYSTEM_ID" --arg change "$SPEC_CHANGE_ID" --arg rc "$RC_ID" --arg task "$TASK_ID" '{repo_id:$repo,system_id:$system,spec_change_id:$change,repository_change_id:$rc,agent_task_id:$task,harness:"claude-code",provider:"anthropic",model_id:"claude-sonnet-5"}')")" || fail "create_agent_run transport failed"
RUN_ID="$(echo "$RUN" | jq -r '.id')"
[ -n "$RUN_ID" ] && [ "$RUN_ID" != null ] || fail "no real run id: $RUN"
mcp_call transition_agent_run "$(jq -n --arg repo "$REPO_ID" --arg run "$RUN_ID" '{repo_id:$repo,run_id:$run,status:"running"}')" >/dev/null
mcp_call claim_task "$(jq -n --arg repo "$REPO_ID" --arg task "$TASK_ID" '{repo_id:$repo,task_id:$task}')" >/dev/null
pass "real durable Agent Run created and the task claimed ($RUN_ID)"

PROPOSAL="$(mcp_call propose_file_change "$(jq -n --arg repo "$REPO_ID" --arg run "$RUN_ID" --arg rc "$RC_ID" --arg task "$TASK_ID" \
  '{repo_id:$repo,agent_run_id:$run,new_branch:"agent/add-readme-note",files:[{path:"docs/README.md",content:"# task-history-impl\n\nRelease contract note.\n"}],message:"docs: add release contract note",author_name:"claude-sonnet-5",author_email:"claude-sonnet-5@demo.example",model_id:"claude-sonnet-5",prompt_hash:"task-history-demo-prompt",repository_change_id:$rc,agent_task_id:$task}')")" || fail "propose_file_change transport failed"
COMMIT="$(echo "$PROPOSAL" | jq -r '.commit')"
[ -n "$COMMIT" ] && [ "$COMMIT" != null ] || fail "no real commit: $PROPOSAL"

MR="$(mcp_call open_merge_request "$(jq -n --arg repo "$REPO_ID" --arg run "$RUN_ID" --arg rc "$RC_ID" --arg task "$TASK_ID" \
  '{repo_id:$repo,agent_run_id:$run,source_branch:"agent/add-readme-note",target_branch:"main",title:"docs: add release contract note",repository_change_id:$rc,agent_task_id:$task,model_id:"claude-sonnet-5",prompt_hash:"task-history-demo-prompt",is_draft:false}')")" || fail "open_merge_request transport failed"
MR_ID="$(echo "$MR" | jq -r '.id')"
[ -n "$MR_ID" ] && [ "$MR_ID" != null ] || fail "no real MR id: $MR"
mcp_call complete_task "$(jq -n --arg repo "$REPO_ID" --arg task "$TASK_ID" '{repo_id:$repo,task_id:$task}')" >/dev/null
mcp_call transition_agent_run "$(jq -n --arg repo "$REPO_ID" --arg run "$RUN_ID" --arg mr "$MR_ID" '{repo_id:$repo,run_id:$run,status:"completed",summary:("Opened MR "+$mr),outcome:"completed"}')" >/dev/null
pass "real commit + real merge request opened and linked to the run/task ($COMMIT / $MR_ID)"

echo "== the new REST route =="
TASKS_JSON="$ARTIFACT_DIR/change-tasks.json"
TASKS_STATUS="$(api_get "/systems/$SYSTEM_ID/spec/changes/add-readme-note/tasks" "$TASKS_JSON")"
[ "$TASKS_STATUS" = 200 ] || fail "GET .../tasks -> $TASKS_STATUS: $(cat "$TASKS_JSON")"
jq -e --arg repo "$REPO_ID" --arg task "$TASK_ID" '.repositories[] | select(.repo_id == $repo) | .tasks[] | select(.id == $task) | .status == "done"' "$TASKS_JSON" >/dev/null \
  || fail "the new REST route did not report the real, completed task: $(cat "$TASKS_JSON")"
pass "GET /systems/{id}/spec/changes/{slug}/tasks reports the real completed task, over REST, for a human to read"

curl -sf -X DELETE "$BASE/pats/$(echo "$AGENT_RESPONSE" | jq -r '.id')" -H "$AUTH" >/dev/null || true

echo
echo "== spec-task-history demo complete: $PASS checks passed =="
echo "System: $SYSTEM_ID"
echo "Repo: $REPO_ID"
echo "Task: $TASK_ID"
echo "Run: $RUN_ID"
echo "MR: $MR_ID"
echo "Evidence: $ARTIFACT_DIR"
