#!/bin/sh
# Phase 9 / 9b-5: falsify the accidental N=1 assumption.
#
# The default mode creates three real upstream bare repositories locally,
# imports them through POST /repos/import as pull mirrors, declares all three
# in one OpenSpec change, and asks the platform to take one immutable baseline
# for the SPEC repository plus the three implementation repositories.
#
# For the real 16-repository dogfood run, provide three real upstream URLs:
#   UPSTREAM_REMOTE_1=... UPSTREAM_REMOTE_2=... UPSTREAM_REMOTE_3=...
# The script deliberately requires three explicit URLs rather than pretending
# that its local fixtures are the user's production system.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/phase9-multirepo-$(date +%Y%m%d-%H%M%S)}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
mkdir -p "$ARTIFACT_DIR"

CURL_INSECURE=""
case "$BASE" in https://*) CURL_INSECURE="-k" ;; esac
curl() { command curl ${CURL_INSECURE:+'-k'} "$@"; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT
SUFFIX="$(date +%s)$$"
AUTH=""
PASS=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }

api_post() {
  endpoint="$1"
  body="$2"
  output="$3"
  status="$(curl -sS -o "$output" -w '%{http_code}' -X POST "$BASE$endpoint" \
    -H "$AUTH" -H 'Content-Type: application/json' -d "$body")"
  printf '%s' "$status"
}

echo "== Phase 9 multi-repository scenario against $BASE =="
curl -sf "$BASE/healthz" >/dev/null || fail "the API is not reachable"
TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server \
  -d client_secret=platform-server-secret)" || fail "Keycloak is unavailable"
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != null ] || fail "Keycloak returned no usable token"
AUTH="Authorization: Bearer $OWNER_TOKEN"
pass "real Keycloak owner token acquired"

ORG_STATUS="$(api_post /orgs "$(jq -n --arg name "Phase 9 Multi Repo $SUFFIX" --arg slug "phase9_multirepo_$SUFFIX" '{name:$name,slug:$slug}')" "$WORKDIR/org.json")"
[ "$ORG_STATUS" = 201 ] || fail "POST /orgs -> $ORG_STATUS: $(cat "$WORKDIR/org.json")"
SYSTEM_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json" | tr '.' '/')"
PATCH_STATUS="$(curl -sS -o "$WORKDIR/system.json" -w '%{http_code}' -X PATCH "$BASE/orgs/$SYSTEM_ID" \
  -H "$AUTH" -H 'Content-Type: application/json' -d '{"kind":"SYSTEM"}')"
[ "$PATCH_STATUS" = 200 ] || fail "PATCH /orgs/{id} kind=SYSTEM -> $PATCH_STATUS: $(cat "$WORKDIR/system.json")"
pass "System created ($SYSTEM_ID)"

REMOTE_1="${UPSTREAM_REMOTE_1:-}"
REMOTE_2="${UPSTREAM_REMOTE_2:-}"
REMOTE_3="${UPSTREAM_REMOTE_3:-}"
if [ -z "$REMOTE_1$REMOTE_2$REMOTE_3" ]; then
  FIXTURE_MODE=1
  UPSTREAM_ROOT="$WORKDIR/upstreams"
  mkdir -p "$UPSTREAM_ROOT"
  n=1
  while [ "$n" -le 3 ]; do
    bare="$UPSTREAM_ROOT/service-$n.git"
    work="$WORKDIR/service-$n"
    git init -q --bare "$bare"
    git init -q -b main "$work"
    git -C "$work" config user.email "phase9@example.com"
    git -C "$work" config user.name "Phase 9 Fixture"
    printf 'service-%s baseline\n' "$n" >"$work/SERVICE.md"
    printf 'contract for service-%s\n' "$n" >"$work/contract.txt"
    git -C "$work" add .
    git -C "$work" commit -q -m "baseline service $n"
    git -C "$work" push -q "$bare" main
    git --git-dir="$bare" symbolic-ref HEAD refs/heads/main
    eval "REMOTE_$n=file://$bare"
    n=$((n + 1))
  done
  pass "three real local upstream histories prepared (fixture mode)"
else
  FIXTURE_MODE=0
  [ -n "$REMOTE_1" ] && [ -n "$REMOTE_2" ] && [ -n "$REMOTE_3" ] || fail "set all three UPSTREAM_REMOTE_1..3 or none"
  pass "three explicit external upstream URLs selected"
fi

IDS=""
TARGET_MIRROR_DISK=""
ROLES="IMPLEMENTATION INFRASTRUCTURE TEST"
n=1
while [ "$n" -le 3 ]; do
  eval "remote=\$REMOTE_$n"
  eval "role=\$(echo \$ROLES | awk '{print \$$n}')"
  repo_path="phase9-mirror-$n-$SUFFIX"
  status="$(api_post /repos/import "$(jq -n --arg path "$repo_path" --arg org "$SYSTEM_ID" --arg remote "$remote" '{path:$path,org_id:$org,remote_url:$remote}')" "$WORKDIR/import-$n.json")"
  [ "$status" = 201 ] || fail "POST /repos/import #$n -> $status: $(cat "$WORKDIR/import-$n.json")"
  repo_id="$(jq -r '.id' "$WORKDIR/import-$n.json")"
  mirror_id="$(jq -r '.mirror_id' "$WORKDIR/import-$n.json")"
  disk_path="$(jq -r '.disk_path' "$WORKDIR/import-$n.json")"
  if [ "$n" -eq 1 ]; then TARGET_MIRROR_DISK="$disk_path"; fi
  if [ "$n" -eq 3 ]; then CONFLICT_MIRROR_DISK="$disk_path"; CONFLICT_REPO_ID="$repo_id"; fi
  [ "$(jq -r '.updated_refs' "$WORKDIR/import-$n.json")" -ge 1 ] || fail "mirror #$n imported no refs"
  add_status="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$repo_id" --arg role "$role" '{repo_id:$repo,role:$role}')" "$WORKDIR/member-$n.json")"
  [ "$add_status" = 201 ] || fail "adding mirror #$n to System -> $add_status: $(cat "$WORKDIR/member-$n.json")"
  IDS="$IDS $repo_id"
  jq -n --arg repo "$repo_id" --arg mirror "$mirror_id" --arg disk "$disk_path" --arg remote "$remote" --arg role "$role" \
    '{repo_id:$repo,mirror_id:$mirror,disk_path:$disk,remote_url:$remote,role:$role}' >"$ARTIFACT_DIR/mirror-$n.json"
  pass "pull mirror #$n imported with real history ($repo_id)"
  n=$((n + 1))
done

SPEC_STATUS="$(api_post /repos "$(jq -n --arg path "phase9-spec-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/spec-repo.json")"
[ "$SPEC_STATUS" = 201 ] || fail "creating SPEC repository -> $SPEC_STATUS: $(cat "$WORKDIR/spec-repo.json")"
SPEC_ID="$(jq -r '.id' "$WORKDIR/spec-repo.json")"
SPEC_DISK="$(jq -r '.disk_path' "$WORKDIR/spec-repo.json")"
SPEC_MEMBER_STATUS="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,role:"SPEC"}')" "$WORKDIR/spec-member.json")"
[ "$SPEC_MEMBER_STATUS" = 201 ] || fail "adding SPEC repository -> $SPEC_MEMBER_STATUS: $(cat "$WORKDIR/spec-member.json")"

SPEC_WORK="$WORKDIR/spec-work"
git init -q -b main "$SPEC_WORK"
git -C "$SPEC_WORK" config user.email "phase9@example.com"
git -C "$SPEC_WORK" config user.name "Phase 9 Fixture"
mkdir -p "$SPEC_WORK/openspec/changes/coordinate-three-services/specs/release"
mkdir -p "$SPEC_WORK/openspec/specs/release"
cat >"$SPEC_WORK/openspec/config.yaml" <<'EOF'
schema: spec-driven
EOF
cat >"$SPEC_WORK/openspec/specs/release/spec.md" <<'EOF'
# Release Management

## Requirements

### Requirement: Services publish release metadata
<!-- id: REQ-REL-MULTI-BASE-001 -->
Every service MUST publish release metadata.

#### Scenario: Metadata is available
- **WHEN** a release is deployed
- **THEN** release metadata can be read
EOF
cat >"$SPEC_WORK/openspec/changes/coordinate-three-services/proposal.md" <<'EOF'
# Coordinate three services

## Why

The release contract must stay aligned across independently deployed services.
EOF
cat >"$SPEC_WORK/openspec/changes/coordinate-three-services/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Update the contract in all three repositories
- [ ] 1.2 Verify each pull mirror baseline
EOF
cat >"$SPEC_WORK/openspec/changes/coordinate-three-services/scope.yaml" <<EOF
repositories:
  - repo_id: $(echo "$IDS" | awk '{print $1}')
  - repo_id: $(echo "$IDS" | awk '{print $2}')
  - repo_id: $(echo "$IDS" | awk '{print $3}')
EOF
cat >"$SPEC_WORK/openspec/changes/coordinate-three-services/specs/release/spec.md" <<'EOF'
## ADDED Requirements

### Requirement: Services expose one release contract
<!-- id: REQ-REL-MULTI-001 -->
Every service MUST expose the same release contract.

#### Scenario: Three services are coordinated
- **WHEN** the change is prepared
- **THEN** all three repositories use the same contract baseline
EOF
git -C "$SPEC_WORK" add .
git -C "$SPEC_WORK" commit -q -m "spec: coordinate three service release contract"
SPEC_SHA="$(git -C "$SPEC_WORK" rev-parse HEAD)"
SPEC_URL="$BASE/$ORG_PATH/phase9-spec-$SUFFIX.git"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
pass "OpenSpec change pushed to the real SPEC repository ($SPEC_SHA)"

CHANGE_JSON="$ARTIFACT_DIR/change.json"
i=0
while [ "$i" -lt "${SPEC_PROJECTION_RETRIES:-120}" ]; do
  status="$(curl -sS -o "$CHANGE_JSON" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/coordinate-three-services" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.repository_changes | length == 3' "$CHANGE_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt "${SPEC_PROJECTION_RETRIES:-120}" ] || fail "the multi-repository OpenSpec projection did not appear: $(cat "$CHANGE_JSON" 2>/dev/null || true)"
jq -e '.scope | length == 3' "$CHANGE_JSON" >/dev/null || fail "scope does not contain three repositories"
jq -e '.repository_changes | all(.status == "PLANNED")' "$CHANGE_JSON" >/dev/null || fail "not all repository changes start PLANNED"
pass "one change projected across exactly three repositories with PLANNED lifecycle rows"

SNAPSHOT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/coordinate-three-services/snapshot" '{}' "$ARTIFACT_DIR/snapshots.json")"
[ "$SNAPSHOT_STATUS" = 200 ] || fail "snapshot action -> $SNAPSHOT_STATUS: $(cat "$ARTIFACT_DIR/snapshots.json")"
jq -e 'length == 4 and all(.base_sha | length == 40)' "$ARTIFACT_DIR/snapshots.json" >/dev/null || fail "snapshot does not contain SPEC plus three real SHA baselines"
cp "$WORKDIR/org.json" "$ARTIFACT_DIR/system.json"
cp "$WORKDIR/spec-repo.json" "$ARTIFACT_DIR/spec-repository.json"
cp "$CHANGE_JSON" "$ARTIFACT_DIR/change-before-check.json"
pass "immutable snapshot captured for SPEC plus all three implementation repositories"

echo "== Agent reads the same facts through MCP =="
AGENT_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n '{name:"phase9-multirepo-agent",kind:"agent",tool_allowlist:["list_capabilities","get_requirement","list_spec_changes","get_spec_change","get_workspace_status","create_workspace","get_workspace","get_workspace_context","adopt_spec_change","list_change_tasks","list_open_tasks","claim_task","complete_task"]}')")" || fail "could not mint the MCP agent PAT"
AGENT_PAT="$(echo "$AGENT_RESPONSE" | jq -r '.token')"
[ -n "$AGENT_PAT" ] && [ "$AGENT_PAT" != null ] || fail "MCP agent PAT was not returned"
echo "$AGENT_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/mcp-agent-grant.json"
INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"phase9-multirepo-agent","version":"1"}}}')" || fail "MCP initialize failed"
MCP_SESSION="$(echo "$INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION" ] || fail "MCP did not return a session id"
mcp_call() {
  tool="$1"
  arguments="$2"
  body="$(jq -n --arg name "$tool" --argjson args "$arguments" '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$name,arguments:$args}}')"
  curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H "mcp-session-id: $MCP_SESSION" \
    -H "Authorization: Bearer $AGENT_PAT" -d "$body" | grep '^data: ' | tail -1 | sed 's/^data: //'
}
CAPABILITIES="$(mcp_call list_capabilities "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo}')")" || fail "MCP list_capabilities transport failed"
echo "$CAPABILITIES" >"$ARTIFACT_DIR/mcp-list-capabilities.json"
echo "$CAPABILITIES" | jq -e '.result.structuredContent.capabilities | length == 1' >/dev/null || fail "MCP did not return the projected capability"
pass "agent reads projected capabilities through MCP"
REQUIREMENT="$(mcp_call get_requirement "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,requirement_key:"REQ-REL-MULTI-BASE-001"}')")" || fail "MCP get_requirement transport failed"
echo "$REQUIREMENT" >"$ARTIFACT_DIR/mcp-get-requirement.json"
echo "$REQUIREMENT" | jq -e '.result.structuredContent.requirement.id == "REQ-REL-MULTI-BASE-001"' >/dev/null || fail "MCP did not return the stable requirement"
pass "agent reads a stable requirement and its scenario through MCP"
CHANGES="$(mcp_call list_spec_changes "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system}')")" || fail "MCP list_spec_changes transport failed"
echo "$CHANGES" >"$ARTIFACT_DIR/mcp-list-spec-changes.json"
echo "$CHANGES" | jq -e '.result.structuredContent.changes[] | select(.slug == "coordinate-three-services")' >/dev/null || fail "MCP did not list the multi-repository change"
pass "agent lists System-level changes through MCP"
TARGET_REPO_ID="$(echo "$IDS" | awk '{print $1}')"
WORKSPACE_STATUS="$(mcp_call get_workspace_status "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"coordinate-three-services"}')")" || fail "MCP get_workspace_status transport failed"
echo "$WORKSPACE_STATUS" >"$ARTIFACT_DIR/mcp-get-workspace-status.json"
echo "$WORKSPACE_STATUS" | jq -e '
  (.result.structuredContent.repositories | length == 3)
  and all(.result.structuredContent.repositories[];
    (.baseline_sha | length == 40)
    and (.current_sha | length == 40)
    and (.baseline_sha == .current_sha)
    and (.diverged == false)
  )
' >/dev/null || fail "MCP workspace status did not match the immutable baselines"
pass "agent compares all three live repository tips with immutable baselines"

# 9d-2: create a real conflicting branch in the third fixture mirror. It
# points at a post-snapshot commit, so the coordinator must report that one
# repository as FAILED while creating the other two. Removing only the
# conflicting fixture ref then lets the exact same workspace key resume.
WORKSPACE_ARGS="$(jq -n --arg system "$SYSTEM_ID" --arg slug coordinate-three-services --arg key "phase9-workspace-$SUFFIX" '{system_id:$system,slug:$slug,workspace_key:$key,branch_prefix:"agent/phase9"}')"
WORKSPACE_BRANCH="agent/phase9/coordinate-three-services/phase9-workspace-$SUFFIX"
if [ "$FIXTURE_MODE" -eq 1 ]; then
  conflict_work="$WORKDIR/service-3"
  printf 'workspace branch conflict\n' >"$conflict_work/phase9-workspace-conflict.txt"
  git -C "$conflict_work" add phase9-workspace-conflict.txt
  git -C "$conflict_work" commit -q -m "test: create workspace branch conflict after snapshot"
  CONFLICT_SHA="$(git -C "$conflict_work" rev-parse HEAD)"
  git --git-dir="$CONFLICT_MIRROR_DISK" fetch -q "$conflict_work" main
  git --git-dir="$CONFLICT_MIRROR_DISK" update-ref "refs/heads/$WORKSPACE_BRANCH" "$CONFLICT_SHA"
  pass "one fixture repository contains a deliberate conflicting workspace branch"
fi

WORKSPACE_PARTIAL="$(mcp_call create_workspace "$WORKSPACE_ARGS")" || fail "MCP create_workspace partial transport failed"
echo "$WORKSPACE_PARTIAL" >"$ARTIFACT_DIR/mcp-create-workspace-partial.json"
WORKSPACE_ID="$(echo "$WORKSPACE_PARTIAL" | jq -r '.result.structuredContent.workspace_id')"
[ -n "$WORKSPACE_ID" ] && [ "$WORKSPACE_ID" != null ] || fail "partial workspace did not return a durable identity"
if [ "$FIXTURE_MODE" -eq 1 ]; then
  echo "$WORKSPACE_PARTIAL" | jq -e '
    .result.structuredContent.status == "PARTIAL"
    and (.result.structuredContent.repositories | length == 3)
    and ([.result.structuredContent.repositories[] | select(.status == "CREATED")] | length == 2)
    and ([.result.structuredContent.repositories[] | select(.status == "FAILED")] | length == 1)
  ' >/dev/null || fail "MCP workspace did not expose the deliberate partial branch creation"
  pass "agent gets a durable workspace with visible partial branch creation"
else
  echo "$WORKSPACE_PARTIAL" | jq -e '.result.structuredContent.status == "READY" and (.result.structuredContent.repositories | length == 3) and all(.result.structuredContent.repositories[]; .status == "CREATED")' >/dev/null || fail "MCP workspace did not create all external branches"
  pass "agent creates a durable workspace across three external repositories"
fi

if [ "$FIXTURE_MODE" -eq 1 ]; then
  git --git-dir="$CONFLICT_MIRROR_DISK" update-ref -d "refs/heads/$WORKSPACE_BRANCH"
fi
WORKSPACE_READY="$(mcp_call create_workspace "$WORKSPACE_ARGS")" || fail "MCP create_workspace retry transport failed"
echo "$WORKSPACE_READY" >"$ARTIFACT_DIR/mcp-create-workspace-ready.json"
echo "$WORKSPACE_READY" | jq -e --arg workspace "$WORKSPACE_ID" '
  .result.structuredContent.workspace_id == $workspace
  and .result.structuredContent.status == "READY"
  and (.result.structuredContent.repositories | length == 3)
  and all(.result.structuredContent.repositories[]; .status == "CREATED")
' >/dev/null || fail "MCP workspace retry did not converge to READY with the same identity"
pass "repeating workspace creation is idempotent and resumes the failed repository"

WORKSPACE_READ="$(mcp_call get_workspace "$(jq -n --arg workspace "$WORKSPACE_ID" '{workspace_id:$workspace}')")" || fail "MCP get_workspace transport failed"
echo "$WORKSPACE_READ" >"$ARTIFACT_DIR/mcp-get-workspace.json"
echo "$WORKSPACE_READ" | jq -e --arg workspace "$WORKSPACE_ID" '
  .result.structuredContent.workspace_id == $workspace
  and .result.structuredContent.status == "READY"
  and ([.result.structuredContent.repositories[].branch_name] | unique | length == 1)
' >/dev/null || fail "MCP workspace read-back did not retain one coordinated branch name"
pass "agent reads the durable workspace and its coordinated branch identities"

# 9d-3: make one real commit on the coordinated branch. The context tool must
# return the changed file relative to the immutable baseline and route only
# tasks linked to that repository_change to the agent.
if [ "$FIXTURE_MODE" -eq 1 ]; then
  WORKSPACE_WORK="$WORKDIR/workspace-service-1"
  git clone -q "$TARGET_MIRROR_DISK" "$WORKSPACE_WORK"
  git -C "$WORKSPACE_WORK" checkout -q "$WORKSPACE_BRANCH"
  printf 'workspace implementation change\n' >"$WORKSPACE_WORK/workspace-change.txt"
  git -C "$WORKSPACE_WORK" add workspace-change.txt
  git -C "$WORKSPACE_WORK" -c user.email=phase9@example.com -c user.name='Phase 9 Fixture' commit -q -m "feat: implement coordinated workspace task"
  git -C "$WORKSPACE_WORK" push -q origin "$WORKSPACE_BRANCH"
  pass "one real implementation commit pushed to the coordinated workspace branch"
fi

if [ "$FIXTURE_MODE" -eq 1 ]; then
  divergence_work="$WORKDIR/service-1"
  printf 'post-snapshot divergence\n' >"$divergence_work/phase9-divergence.txt"
  git -C "$divergence_work" add phase9-divergence.txt
  git -C "$divergence_work" commit -q -m "test: advance one implementation mirror after snapshot"
  git -C "$divergence_work" push -q "$UPSTREAM_ROOT/service-1.git" main
  DIVERGENCE_SHA="$(git -C "$divergence_work" rev-parse HEAD)"
  git --git-dir="$TARGET_MIRROR_DISK" fetch -q "$UPSTREAM_ROOT/service-1.git" main
  git --git-dir="$TARGET_MIRROR_DISK" update-ref refs/heads/main "$DIVERGENCE_SHA"
  WORKSPACE_DIVERGED="$(mcp_call get_workspace_status "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"coordinate-three-services"}')")" || fail "MCP get_workspace_status divergence transport failed"
  echo "$WORKSPACE_DIVERGED" >"$ARTIFACT_DIR/mcp-get-workspace-status-diverged.json"
  echo "$WORKSPACE_DIVERGED" | jq -e --arg repo "$TARGET_REPO_ID" --arg sha "$DIVERGENCE_SHA" '
    any(.result.structuredContent.repositories[];
      .repo_id == $repo
      and .current_sha == $sha
      and .diverged == true
    )
    and all(.result.structuredContent.repositories[];
      .repo_id == $repo or .diverged == false
    )
  ' >/dev/null || fail "MCP did not detect a post-snapshot repository divergence"
  pass "agent detects a real post-snapshot default-branch divergence"
fi
ADOPTION="$(mcp_call adopt_spec_change "$(jq -n --arg system "$SYSTEM_ID" --arg slug coordinate-three-services --arg repo "$TARGET_REPO_ID" '{system_id:$system,slug:$slug,repo_id:$repo}')")" || fail "MCP adopt_spec_change transport failed"
echo "$ADOPTION" >"$ARTIFACT_DIR/mcp-adopt-spec-change.json"
echo "$ADOPTION" | jq -e '.result.structuredContent.repository_change_status == "IN_PROGRESS" and (.result.structuredContent.tasks | length == 2) and all(.result.structuredContent.tasks[]; .spec_change_task_id != null and .repository_change_id != null)' >/dev/null || fail "MCP adoption did not create two linked tasks in IN_PROGRESS"
pass "agent adopts the change into a repository queue with traceability links"
AGGREGATED="$(mcp_call list_change_tasks "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"coordinate-three-services"}')")" || fail "MCP list_change_tasks transport failed"
echo "$AGGREGATED" >"$ARTIFACT_DIR/mcp-list-change-tasks.json"
echo "$AGGREGATED" | jq -e --arg repo "$TARGET_REPO_ID" '
  (.result.structuredContent.repositories | length == 3)
  and any(.result.structuredContent.repositories[];
    .repo_id == $repo
    and (.tasks | length == 2)
    and all(.tasks[]; .spec_change_task_id != null and .repository_change_id != null)
  )
' >/dev/null || fail "MCP did not aggregate adopted tasks by repository with traceability"
pass "agent sees adopted tasks grouped by repository with traceability links"
WORKSPACE_CONTEXT="$(mcp_call get_workspace_context "$(jq -n --arg workspace "$WORKSPACE_ID" '{workspace_id:$workspace}')")" || fail "MCP get_workspace_context transport failed"
echo "$WORKSPACE_CONTEXT" >"$ARTIFACT_DIR/mcp-get-workspace-context.json"
if [ "$FIXTURE_MODE" -eq 1 ]; then
  echo "$WORKSPACE_CONTEXT" | jq -e --arg repo "$TARGET_REPO_ID" '
    .result.structuredContent.status == "READY"
    and (.result.structuredContent.repositories | length == 3)
    and any(.result.structuredContent.repositories[];
      .repo_id == $repo and (.tasks | length == 2) and (.files | length == 1)
    )
  ' >/dev/null || fail "MCP workspace context did not route the changed file and linked tasks"
else
  echo "$WORKSPACE_CONTEXT" | jq -e --arg repo "$TARGET_REPO_ID" '
    .result.structuredContent.status == "READY"
    and (.result.structuredContent.repositories | length == 3)
    and any(.result.structuredContent.repositories[];
      .repo_id == $repo and (.tasks | length == 2) and (.files | length == 0)
    )
  ' >/dev/null || fail "MCP workspace context did not route linked tasks"
fi
if [ "$FIXTURE_MODE" -eq 1 ]; then
  echo "$WORKSPACE_CONTEXT" | jq -e --arg repo "$TARGET_REPO_ID" '
    any(.result.structuredContent.repositories[];
      .repo_id == $repo
      and .files[0].path == "workspace-change.txt"
      and .files[0].kind == "added"
    )
  ' >/dev/null || fail "MCP workspace context did not report the real changed file"
fi
pass "agent receives changed files and only the linked repository tasks"
REST_ADOPTION_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/coordinate-three-services/repositories/$TARGET_REPO_ID/adopt" '{}' "$ARTIFACT_DIR/rest-adopt-spec-change.json")"
[ "$REST_ADOPTION_STATUS" = 200 ] || fail "REST adoption retry -> $REST_ADOPTION_STATUS: $(cat "$ARTIFACT_DIR/rest-adopt-spec-change.json")"
jq -e '.repository_change_status == "IN_PROGRESS" and (.tasks | length == 2)' "$ARTIFACT_DIR/rest-adopt-spec-change.json" >/dev/null || fail "REST adoption retry is not idempotent"
pass "REST adoption endpoint repeats idempotently"
OPEN_TASKS="$(mcp_call list_open_tasks "$(jq -n --arg repo "$TARGET_REPO_ID" '{repo_id:$repo}')")" || fail "MCP list_open_tasks transport failed"
echo "$OPEN_TASKS" >"$ARTIFACT_DIR/mcp-list-open-tasks.json"
TASK_ID="$(echo "$OPEN_TASKS" | jq -r '.result.structuredContent.tasks[0].id')"
[ -n "$TASK_ID" ] && [ "$TASK_ID" != null ] || fail "MCP adoption did not expose an open task"
CLAIMED="$(mcp_call claim_task "$(jq -n --arg repo "$TARGET_REPO_ID" --arg task "$TASK_ID" '{repo_id:$repo,task_id:$task}')")" || fail "MCP claim_task transport failed"
echo "$CLAIMED" >"$ARTIFACT_DIR/mcp-claim-task.json"
echo "$CLAIMED" | jq -e '.result.structuredContent.status == "in_progress" and .result.structuredContent.claimed_by != null' >/dev/null || fail "MCP did not claim the adopted task"
pass "agent claims one adopted task atomically"

# Push an unrelated SPEC commit while the queue item is in progress. The
# stable section/number reconciliation must preserve the queue row and its
# foreign-key links across this reimport.
git -C "$SPEC_WORK" commit --allow-empty -q -m "spec: reimport while agent task is active"
REIMPORT_SHA="$(git -C "$SPEC_WORK" rev-parse HEAD)"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
i=0
while [ "$i" -lt 30 ]; do
  latest="$(curl -sS "$BASE/systems/$SYSTEM_ID/spec/changes/coordinate-three-services" -H "$AUTH" 2>/dev/null || true)"
  if echo "$latest" | jq -e --arg sha "$REIMPORT_SHA" '.created_from_sha == $sha' >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 30 ] || fail "spec reimport after adoption did not complete"
COMPLETED="$(mcp_call complete_task "$(jq -n --arg repo "$TARGET_REPO_ID" --arg task "$TASK_ID" '{repo_id:$repo,task_id:$task}')")" || fail "MCP complete_task transport failed"
echo "$COMPLETED" >"$ARTIFACT_DIR/mcp-complete-task.json"
echo "$COMPLETED" | jq -e '.result.structuredContent.status == "done" and .result.structuredContent.spec_change_task_id != null and .result.structuredContent.repository_change_id != null' >/dev/null || fail "MCP completion lost task traceability after reimport"
pass "agent claims and completes a linked task after a spec reimport"
MCP_CHANGE="$(mcp_call get_spec_change "$(jq -n --arg system "$SYSTEM_ID" '{system_id:$system,slug:"coordinate-three-services"}')")" || fail "MCP get_spec_change transport failed"
echo "$MCP_CHANGE" >"$ARTIFACT_DIR/mcp-get-spec-change.json"
echo "$MCP_CHANGE" | jq -e '.result.structuredContent.scope | length == 3' >/dev/null || fail "MCP change scope is not three repositories"
echo "$MCP_CHANGE" | jq -e '.result.structuredContent.snapshots | length == 4' >/dev/null || fail "MCP change snapshots are not SPEC plus three repositories"
pass "agent reads complete scope, lifecycle and immutable snapshots through MCP"

# In fixture mode, independently compare each imported mirror's real Git tip
# with its local upstream. This is deliberately an external oracle, not a
# replay of the import response.
if [ -n "${UPSTREAM_ROOT:-}" ]; then
  n=1
  while [ "$n" -le 3 ]; do
    eval "remote_path=\$UPSTREAM_ROOT/service-$n.git"
    repo_id="$(jq -r '.id' "$WORKDIR/import-$n.json")"
    disk_path="$(jq -r '.disk_path' "$WORKDIR/import-$n.json")"
    upstream_sha="$(git --git-dir="$remote_path" rev-parse refs/heads/main)"
    mirror_sha="$(git --git-dir="$disk_path" rev-parse refs/heads/main)"
    [ "$upstream_sha" = "$mirror_sha" ] || fail "mirror #$n tip differs from upstream"
    n=$((n + 1))
  done
  pass "independent Git oracle confirms all three pull mirrors match upstream tips"
fi

jq -n --arg system "$SYSTEM_ID" --arg spec "$SPEC_ID" --arg spec_sha "$SPEC_SHA" \
  --argjson snapshots "$(cat "$ARTIFACT_DIR/snapshots.json")" \
  '{system_id:$system,spec_repo_id:$spec,spec_commit:$spec_sha,implementation_repo_count:3,snapshot_count:($snapshots|length),snapshots:$snapshots,fixture_mode:(env.UPSTREAM_REMOTE_1 == null)}' \
  >"$ARTIFACT_DIR/manifest.json"

echo
echo "Scenario complete: $PASS checks passed"
echo "System: $SYSTEM_ID"
echo "Evidence: $ARTIFACT_DIR"
