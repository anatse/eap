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
SUFFIX="$(date +%s)$$"
AUTH=""
PASS=0
FAIL=0
MIRROR_PAIRS=""

cleanup() {
  # Imports are intentionally retained as repositories for post-run
  # inspection, but their pull bindings must not keep pointing at fixture
  # paths that disappear with WORKDIR. Delete only mirror rows created by
  # this scenario; never remove a repository or an operator's pre-existing
  # mirror.
  for pair in $MIRROR_PAIRS; do
    repo_id="${pair%%:*}"
    mirror_id="${pair#*:}"
    if [ -n "$AUTH" ]; then
      curl -sS -X DELETE "$BASE/repos/$repo_id/mirrors/$mirror_id" -H "$AUTH" >/dev/null 2>&1 || true
    fi
  done
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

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
DEPENDENT_MIRROR_DISK=""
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
  MIRROR_PAIRS="$MIRROR_PAIRS $repo_id:$mirror_id"
  disk_path="$(jq -r '.disk_path' "$WORKDIR/import-$n.json")"
  if [ "$n" -eq 1 ]; then TARGET_MIRROR_DISK="$disk_path"; fi
  if [ "$n" -eq 2 ]; then DEPENDENT_MIRROR_DISK="$disk_path"; fi
  if [ "$n" -eq 3 ]; then CONFLICT_MIRROR_DISK="$disk_path"; ARCH_MIRROR_DISK="$disk_path"; CONFLICT_REPO_ID="$repo_id"; fi
  [ "$(jq -r '.updated_refs' "$WORKDIR/import-$n.json")" -ge 1 ] || fail "mirror #$n imported no refs"
  add_status="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$repo_id" --arg role "$role" '{repo_id:$repo,role:$role}')" "$WORKDIR/member-$n.json")"
  [ "$add_status" = 201 ] || fail "adding mirror #$n to System -> $add_status: $(cat "$WORKDIR/member-$n.json")"
  IDS="$IDS $repo_id"
  jq -n --arg repo "$repo_id" --arg mirror "$mirror_id" --arg disk "$disk_path" --arg remote "$remote" --arg role "$role" \
    '{repo_id:$repo,mirror_id:$mirror,disk_path:$disk,remote_url:$remote,role:$role}' >"$ARTIFACT_DIR/mirror-$n.json"
  pass "pull mirror #$n imported with real history ($repo_id)"
  n=$((n + 1))
done

TARGET_REPO_ID="$(echo "$IDS" | awk '{print $1}')"
DEPENDENT_REPO_ID="$(echo "$IDS" | awk '{print $2}')"

# Add one factual dependency to the second real mirror. The impact analyzer
# must resolve this exact repository URL, while a later scoped agent must not
# see the edge when it lacks read access to the dependent repository.
DEPENDENT_WORK="$WORKDIR/dependent-work"
git clone -q "$DEPENDENT_MIRROR_DISK" "$DEPENDENT_WORK"
git -C "$DEPENDENT_WORK" config user.email "phase9@example.com"
git -C "$DEPENDENT_WORK" config user.name "Phase 9 Fixture"
cat >"$DEPENDENT_WORK/.gitmodules" <<EOF
[submodule "target-service"]
    path = vendor/target-service
    url = phase9-mirror-1-$SUFFIX.git
EOF
git -C "$DEPENDENT_WORK" add .gitmodules
git -C "$DEPENDENT_WORK" commit -q -m "test: declare target service dependency"
DEPENDENCY_SHA="$(git -C "$DEPENDENT_WORK" rev-parse HEAD)"
git -C "$DEPENDENT_WORK" push -q origin main
cp "$DEPENDENT_WORK/.gitmodules" "$ARTIFACT_DIR/dependent-gitmodules"
jq -n --arg dependent "$DEPENDENT_REPO_ID" --arg target "$TARGET_REPO_ID" --arg sha "$DEPENDENCY_SHA" --arg url "phase9-mirror-1-$SUFFIX.git" \
  '{dependent_repo_id:$dependent,target_repo_id:$target,commit_sha:$sha,declared_url:$url}' \
  >"$ARTIFACT_DIR/impact-fixture.json"
pass "second mirror contains a real .gitmodules edge to the first mirror ($DEPENDENCY_SHA)"

# Publish one explicit architecture stable-id binding through the real Git
# HTTP path. This keeps the live proof symmetric: impact must report both the
# ordinary dependency edge and the architecture-owned binding.
ARCH_WORK="$WORKDIR/architecture-work"
git clone -q "$ARCH_MIRROR_DISK" "$ARCH_WORK"
git -C "$ARCH_WORK" config user.email "phase9@example.com"
git -C "$ARCH_WORK" config user.name "Phase 9 Fixture"
cat >"$ARCH_WORK/architecture.yaml" <<EOF
elements:
  - id: ARCH-SHARED-RELEASE
    name: Shared release contract
    kind: component
    bindings:
      - repo: phase9-mirror-1-$SUFFIX
        path_glob: contract.txt
EOF
git -C "$ARCH_WORK" add architecture.yaml
git -C "$ARCH_WORK" commit -q -m "arch: bind shared release contract"
ARCH_SHA="$(git -C "$ARCH_WORK" rev-parse HEAD)"
ARCH_URL="$BASE/$ORG_PATH/phase9-mirror-3-$SUFFIX.git"
GIT_SSL_NO_VERIFY=true git -C "$ARCH_WORK" -c "http.extraHeader=$AUTH" push -q "$ARCH_URL" main
ARCH_JSON="$ARTIFACT_DIR/architecture.json"
i=0
while [ "$i" -lt "${ARCH_PROJECTION_RETRIES:-120}" ]; do
  status="$(curl -sS -o "$ARCH_JSON" -w '%{http_code}' "$BASE/repos/$(echo "$IDS" | awk '{print $3}')/architecture" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.elements | any(.[]; .stable_id == "ARCH-SHARED-RELEASE")' "$ARCH_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt "${ARCH_PROJECTION_RETRIES:-120}" ] || fail "the architecture stable-id projection did not appear: $(cat "$ARCH_JSON" 2>/dev/null || true)"
jq -e --arg target "phase9-mirror-1-$SUFFIX" '
  .elements | any(.[]; (.stable_id == "ARCH-SHARED-RELEASE"
    and (.bindings | any(.[]; .repo == $target and .path_glob == "contract.txt"))))
' "$ARCH_JSON" >/dev/null || fail "architecture projection lost the explicit target binding"
cp "$ARCH_WORK/architecture.yaml" "$ARTIFACT_DIR/architecture.yaml"
jq -n --arg repo "$(echo "$IDS" | awk '{print $3}')" --arg sha "$ARCH_SHA" --arg element ARCH-SHARED-RELEASE \
  '{architecture_repo_id:$repo,commit_sha:$sha,element_id:$element}' >"$ARTIFACT_DIR/architecture-fixture.json"
pass "third mirror published a real architecture stable-id binding ($ARCH_SHA)"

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

# The projection is asynchronous. Probe its explicit status immediately and
# then wait for the importer, so a successful push is never reported as an
# empty specification merely because Kafka has not delivered the event yet.
SPEC_STATUS_INITIAL="$(curl -sS "$BASE/repos/$SPEC_ID/spec/status" -H "$AUTH")"
jq -e '.status == "pending" or .status == "ready"' <<EOF >/dev/null
$SPEC_STATUS_INITIAL
EOF
SPEC_STATUS_FINAL="$SPEC_STATUS_INITIAL"
i=0
while [ "$i" -lt "${SPEC_PROJECTION_RETRIES:-120}" ]; do
  if [ "$(printf '%s\n' "$SPEC_STATUS_FINAL" | jq -r '.status')" = "ready" ]; then break; fi
  i=$((i + 1)); sleep 1
  SPEC_STATUS_FINAL="$(curl -sS "$BASE/repos/$SPEC_ID/spec/status" -H "$AUTH")"
done
[ "$(printf '%s\n' "$SPEC_STATUS_FINAL" | jq -r '.status')" = "ready" ] || fail "the OpenSpec projection status did not become ready: $SPEC_STATUS_FINAL"
jq -e --arg sha "$SPEC_SHA" '.current_sha == $sha and .source_sha == $sha and .parse_error == null' <<EOF >/dev/null
$SPEC_STATUS_FINAL
EOF
jq -n --argjson initial "$SPEC_STATUS_INITIAL" --argjson final "$SPEC_STATUS_FINAL" \
  '{initial:$initial,final:$final}' >"$ARTIFACT_DIR/spec-status.json"
pass "OpenSpec status distinguishes asynchronous pending from ready projection"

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
REST_IMPACT_STATUS="$(curl -sS -o "$ARTIFACT_DIR/rest-impact.json" -w '%{http_code}' "$BASE/repos/$TARGET_REPO_ID/impact" -H "$AUTH")"
[ "$REST_IMPACT_STATUS" = 200 ] || fail "REST impact analysis -> $REST_IMPACT_STATUS: $(cat "$ARTIFACT_DIR/rest-impact.json")"
jq -e --arg target "$TARGET_REPO_ID" --arg dependent "$DEPENDENT_REPO_ID" '
  .target_repo_id == $target and (.submodules | length == 1)
  and .submodules[0].dependent_repo_id == $dependent
  and (.architecture | length == 1)
  and .architecture[0].element_id == "ARCH-SHARED-RELEASE"
' "$ARTIFACT_DIR/rest-impact.json" >/dev/null || fail "REST impact analysis did not resolve the real .gitmodules edge"
pass "REST impact analysis resolves the real dependency"

AGENT_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n '{name:"phase9-multirepo-agent",kind:"agent",tool_allowlist:["list_capabilities","get_requirement","get_impact","list_spec_changes","get_spec_change","get_workspace_status","create_workspace","get_workspace","get_workspace_context","adopt_spec_change","list_change_tasks","list_open_tasks","claim_task","complete_task","list_agent_activity"]}')")" || fail "could not mint the MCP agent PAT"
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

# Keep the coordinator session above and the two implementation sessions below
# deliberately separate.  The latter are the shape an external harness uses:
# it receives one short-lived Agent Run grant and can only see its assigned
# repository.
mcp_call_as() {
  agent_token="$1"
  agent_session="$2"
  tool="$3"
  arguments="$4"
  body="$(jq -n --arg name "$tool" --argjson args "$arguments" '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$name,arguments:$args}}')"
  response="$(curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H "mcp-session-id: $agent_session" \
    -H "Authorization: Bearer $agent_token" -d "$body")" || return 1
  json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
  if echo "$json_line" | jq -e '.result.structuredContent' >/dev/null 2>&1; then
    echo "$json_line" | jq -c '.result.structuredContent'
  else
    echo "$json_line"
  fi
}
MCP_IMPACT="$(mcp_call get_impact "$(jq -n --arg repo "$TARGET_REPO_ID" '{repo_id:$repo}')")" || fail "MCP get_impact transport failed"
echo "$MCP_IMPACT" >"$ARTIFACT_DIR/mcp-get-impact.json"
jq -S '.result.structuredContent' "$ARTIFACT_DIR/mcp-get-impact.json" >"$WORKDIR/mcp-impact-normalized.json"
jq -S . "$ARTIFACT_DIR/rest-impact.json" >"$WORKDIR/rest-impact-normalized.json"
diff -u "$WORKDIR/rest-impact-normalized.json" "$WORKDIR/mcp-impact-normalized.json" >/dev/null || fail "REST and MCP impact results differ"
pass "MCP get_impact returns the same factual result as REST"

LIMITED_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --arg target "$TARGET_REPO_ID" --arg spec "$SPEC_ID" '{name:"phase9-impact-limited-agent",kind:"agent",repo_ids:[$target,$spec],tool_allowlist:["get_impact"]}')")" || fail "could not mint the limited MCP agent PAT"
LIMITED_PAT="$(echo "$LIMITED_RESPONSE" | jq -r '.token')"
[ -n "$LIMITED_PAT" ] && [ "$LIMITED_PAT" != null ] || fail "limited MCP agent PAT was not returned"
LIMITED_INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"phase9-impact-limited-agent","version":"1"}}}')" || fail "limited MCP initialize failed"
LIMITED_SESSION="$(echo "$LIMITED_INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$LIMITED_SESSION" ] || fail "limited MCP session id was not returned"
LIMITED_IMPACT="$(body="$(jq -n --arg repo "$TARGET_REPO_ID" '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:"get_impact",arguments:{repo_id:$repo}}}')"; curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' -H "mcp-session-id: $LIMITED_SESSION" -H "Authorization: Bearer $LIMITED_PAT" -d "$body" | grep '^data: ' | tail -1 | sed 's/^data: //')" || fail "limited MCP get_impact transport failed"
echo "$LIMITED_IMPACT" >"$ARTIFACT_DIR/mcp-get-impact-limited.json"
echo "$LIMITED_IMPACT" | jq -e '.result.structuredContent.submodules == [] and .result.structuredContent.architecture == []' >/dev/null || fail "MCP impact leaked data from unreadable repositories"
pass "MCP impact enforces per-source repository ACLs"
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
    if [ "$n" -eq 2 ]; then
      [ "$mirror_sha" = "$DEPENDENCY_SHA" ] || fail "mirror #2 tip does not contain the dependency commit"
    elif [ "$n" -eq 3 ]; then
      [ "$mirror_sha" = "$ARCH_SHA" ] || fail "mirror #3 tip does not contain the architecture commit"
    else
      [ "$upstream_sha" = "$mirror_sha" ] || fail "mirror #$n tip differs from upstream"
    fi
    n=$((n + 1))
  done
  pass "independent Git oracle confirms the target baseline and two intentional fixture commits"
fi

# Materialize the base manifest before extending it with the pilot evidence
# below.  Keeping the base facts in the same file makes the artifact export
# self-contained even when a later pilot assertion fails.
jq -n --arg system "$SYSTEM_ID" --arg spec "$SPEC_ID" --arg spec_sha "$SPEC_SHA" \
  --argjson snapshots "$(cat "$ARTIFACT_DIR/snapshots.json")" \
  '{system_id:$system,spec_repo_id:$spec,spec_commit:$spec_sha,implementation_repo_count:3,snapshot_count:($snapshots|length),snapshots:$snapshots,fixture_mode:(env.UPSTREAM_REMOTE_1 == null)}' \
  >"$ARTIFACT_DIR/manifest.json"

# Pilot Track PT-6.2: the previous sections prove that one OpenSpec change can
# span three repositories.  Now bind two independently scoped implementation
# agents to two different repository-change rows of that same change.  This is
# intentionally driven through MCP, like an external Codex/Claude/GigaCode
# adapter would drive it; the script only supplies deterministic fixture edits.
echo "== Two durable Agent Runs work in parallel on the same three-repository change =="
for scoped_repo in "$TARGET_REPO_ID" "$DEPENDENT_REPO_ID" "$CONFLICT_REPO_ID"; do
  scoped_adoption="$(mcp_call adopt_spec_change "$(jq -n --arg system "$SYSTEM_ID" --arg slug coordinate-three-services --arg repo "$scoped_repo" '{system_id:$system,slug:$slug,repo_id:$repo}')")" \
    || fail "adopting the three-repository change for $scoped_repo failed"
  echo "$scoped_adoption" >"$ARTIFACT_DIR/pilot-adoption-$scoped_repo.json"
done
pass "all three repository task queues are adopted for one OpenSpec change"

SPEC_CHANGE_ID="$(jq -r '.repository_changes[0].spec_change_id' "$CHANGE_JSON")"
RC_ONE="$(jq -r --arg repo "$TARGET_REPO_ID" '.repository_changes[] | select(.repo_id == $repo) | .id' "$CHANGE_JSON")"
RC_TWO="$(jq -r --arg repo "$DEPENDENT_REPO_ID" '.repository_changes[] | select(.repo_id == $repo) | .id' "$CHANGE_JSON")"
OPEN_ONE="$(mcp_call list_open_tasks "$(jq -n --arg repo "$TARGET_REPO_ID" '{repo_id:$repo}')")"
OPEN_TWO="$(mcp_call list_open_tasks "$(jq -n --arg repo "$DEPENDENT_REPO_ID" '{repo_id:$repo}')")"
TASK_ONE="$(echo "$OPEN_ONE" | jq -r --arg rc "$RC_ONE" '.result.structuredContent.tasks[] | select(.repository_change_id == $rc) | .id' | head -1)"
TASK_TWO="$(echo "$OPEN_TWO" | jq -r --arg rc "$RC_TWO" '.result.structuredContent.tasks[] | select(.repository_change_id == $rc) | .id' | head -1)"
[ -n "$TASK_ONE" ] && [ "$TASK_ONE" != null ] || fail "no open task found for the first scoped Agent Run"
[ -n "$TASK_TWO" ] && [ "$TASK_TWO" != null ] || fail "no open task found for the second scoped Agent Run"

RUN_TOOLS='["create_agent_run","transition_agent_run","create_context_pack","get_context_pack","get_workspace_context","get_agent_run","claim_task","complete_task","commit_workspace_changes","open_merge_request","list_agent_activity","post_check_run","submit_review","get_merge_request_feedback"]'
PAT_ONE_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg repo "$TARGET_REPO_ID" --argjson tools "$RUN_TOOLS" \
    '{name:"pilot-two-agents-one",kind:"agent",repo_ids:[$repo],path_globs:["tests/**"],tool_allowlist:$tools}')")" \
  || fail "could not mint first separately scoped harness grant"
PAT_ONE_ID="$(echo "$PAT_ONE_RESPONSE" | jq -r '.id')"
PAT_ONE_TOKEN="$(echo "$PAT_ONE_RESPONSE" | jq -r '.token')"
echo "$PAT_ONE_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/pilot-agent-one-grant.json"

PAT_TWO_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg repo "$DEPENDENT_REPO_ID" --argjson tools "$RUN_TOOLS" \
    '{name:"pilot-two-agents-two",kind:"agent",repo_ids:[$repo],path_globs:["tests/**"],tool_allowlist:$tools}')")" \
  || fail "could not mint second separately scoped harness grant"
PAT_TWO_ID="$(echo "$PAT_TWO_RESPONSE" | jq -r '.id')"
PAT_TWO_TOKEN="$(echo "$PAT_TWO_RESPONSE" | jq -r '.token')"
echo "$PAT_TWO_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/pilot-agent-two-grant.json"
[ "$PAT_ONE_ID" != "$PAT_TWO_ID" ] || fail "two harness grants unexpectedly share an id"
pass "two external-harness sessions received distinct repository-scoped grants"

INIT_ONE="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":31,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"pilot-harness-one","version":"1"}}}')" \
  || fail "first harness MCP session failed"
PILOT_SESSION_ONE="$(echo "$INIT_ONE" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
INIT_TWO="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":32,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"pilot-harness-two","version":"1"}}}')" \
  || fail "second harness MCP session failed"
PILOT_SESSION_TWO="$(echo "$INIT_TWO" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$PILOT_SESSION_ONE" ] && [ -n "$PILOT_SESSION_TWO" ] && [ "$PILOT_SESSION_ONE" != "$PILOT_SESSION_TWO" ] \
  || fail "two harnesses did not receive independent MCP sessions"
pass "two harnesses established independent MCP sessions"

RUN_ONE="$(mcp_call_as "$PAT_ONE_TOKEN" "$PILOT_SESSION_ONE" create_agent_run "$(jq -n \
  --arg repo "$TARGET_REPO_ID" --arg system "$SYSTEM_ID" --arg change "$SPEC_CHANGE_ID" --arg rc "$RC_ONE" --arg task "$TASK_ONE" \
  '{repo_id:$repo,system_id:$system,spec_change_id:$change,repository_change_id:$rc,agent_task_id:$task,harness:"external-pilot-adapter",provider:"codex",model_id:"codex-pilot-agent-a"}')")" \
  || fail "first durable Agent Run creation failed"
RUN_TWO="$(mcp_call_as "$PAT_TWO_TOKEN" "$PILOT_SESSION_TWO" create_agent_run "$(jq -n \
  --arg repo "$DEPENDENT_REPO_ID" --arg system "$SYSTEM_ID" --arg change "$SPEC_CHANGE_ID" --arg rc "$RC_TWO" --arg task "$TASK_TWO" \
  '{repo_id:$repo,system_id:$system,spec_change_id:$change,repository_change_id:$rc,agent_task_id:$task,harness:"external-pilot-adapter",provider:"codex",model_id:"codex-pilot-agent-b"}')")" \
  || fail "second durable Agent Run creation failed"
echo "$RUN_ONE" | jq 'del(.grant_token)' >"$ARTIFACT_DIR/pilot-agent-one-run-created.json"
echo "$RUN_TWO" | jq 'del(.grant_token)' >"$ARTIFACT_DIR/pilot-agent-two-run-created.json"
RUN_ONE_ID="$(echo "$RUN_ONE" | jq -r '.id')"
RUN_ONE_TOKEN="$(echo "$RUN_ONE" | jq -r '.grant_token')"
RUN_TWO_ID="$(echo "$RUN_TWO" | jq -r '.id')"
RUN_TWO_TOKEN="$(echo "$RUN_TWO" | jq -r '.grant_token')"
echo "$RUN_ONE" | jq -e '.id != null and .policy_decision_id != null and .grant_token != null' >/dev/null || fail "first Agent Run has no policy decision or child grant"
echo "$RUN_TWO" | jq -e '.id != null and .policy_decision_id != null and .grant_token != null' >/dev/null || fail "second Agent Run has no policy decision or child grant"
echo "$RUN_ONE" | jq -e --arg repo "$TARGET_REPO_ID" --arg rc "$RC_ONE" --arg task "$TASK_ONE" '.repo_id == $repo and .repository_change_id == $rc and .agent_task_id == $task' >/dev/null || fail "first Agent Run trace links are wrong"
echo "$RUN_TWO" | jq -e --arg repo "$DEPENDENT_REPO_ID" --arg rc "$RC_TWO" --arg task "$TASK_TWO" '.repo_id == $repo and .repository_change_id == $rc and .agent_task_id == $task' >/dev/null || fail "second Agent Run trace links are wrong"
pass "two durable Agent Runs link different repository tasks in one change"

run_pilot_agent() {
  label="$1"; token="$2"; session="$3"; run_id="$4"; repo="$5"; task="$6"; rc="$7"; file="$8"; text="$9"; model="${10}"; prompt="${11}"
  start_ms="$(date +%s%3N)"
  transition="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"running",summary:"External harness started from the adopted OpenSpec task"}')")" || return 1
  echo "$transition" >"$ARTIFACT_DIR/$label-run-running.json"
  context="$(mcp_call_as "$token" "$session" create_context_pack "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,ref:"main"}')")" || return 1
  echo "$context" >"$ARTIFACT_DIR/$label-context-pack.json"
  echo "$context" | jq -e --arg run "$run_id" '.run_id == $run and .manifest_hash != null' >/dev/null || return 1
  claim="$(mcp_call_as "$token" "$session" claim_task "$(jq -n --arg repo "$repo" --arg task "$task" '{repo_id:$repo,task_id:$task}')")" || return 1
  echo "$claim" >"$ARTIFACT_DIR/$label-task-claimed.json"
  echo "$claim" | jq -e '.status == "in_progress"' >/dev/null || return 1
  # get_workspace_context is a System-scoped read.  A run grant is deliberately
  # repository-scoped, so the coordinator supplies this narrow, pre-read fact;
  # the implementation agent never receives the other repositories' context.
  echo "$WORKSPACE_CONTEXT" | jq --arg repo "$repo" '.result.structuredContent | {workspace_id:.workspace_id,repository:(.repositories[] | select(.repo_id == $repo))}' \
    >"$ARTIFACT_DIR/$label-workspace-context-before.json"
  branch="$(echo "$WORKSPACE_CONTEXT" | jq -r --arg repo "$repo" '.result.structuredContent.repositories[] | select(.repo_id == $repo) | .branch_name')"
  expected="$(echo "$WORKSPACE_CONTEXT" | jq -r --arg repo "$repo" '.result.structuredContent.repositories[] | select(.repo_id == $repo) | .current_sha')"
  [ -n "$branch" ] && [ "$branch" != null ] && [ -n "$expected" ] && [ "$expected" != null ] || return 1
  proposal="$(mcp_call_as "$token" "$session" commit_workspace_changes "$(jq -n \
    --arg repo "$repo" --arg workspace "$WORKSPACE_ID" --arg run "$run_id" --arg expected "$expected" --arg file "$file" --arg content "$text" --arg model "$model" --arg prompt "$prompt" \
    --arg msg "feat: implement coordinated contract slice ($label)" \
    '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:$file,content:$content}],message:$msg,author_name:$model,author_email:(($model+"@pilot.example")),model_id:$model,prompt_hash:$prompt}')")" || return 1
  echo "$proposal" >"$ARTIFACT_DIR/$label-workspace-commit.json"
  commit="$(echo "$proposal" | jq -r '.commit')"
  [ -n "$commit" ] && [ "$commit" != null ] || return 1
  mr="$(mcp_call_as "$token" "$session" open_merge_request "$(jq -n \
    --arg repo "$repo" --arg run "$run_id" --arg branch "$branch" --arg rc "$rc" --arg task "$task" --arg model "$model" --arg prompt "$prompt" \
    '{repo_id:$repo,agent_run_id:$run,source_branch:$branch,target_branch:"main",title:("Coordinate release contract — "+$model),description:"External harness implementation linked to the same three-repository OpenSpec change.",repository_change_id:$rc,agent_task_id:$task,model_id:$model,prompt_hash:$prompt}')")" || return 1
  echo "$mr" >"$ARTIFACT_DIR/$label-merge-request.json"
  mr_id="$(echo "$mr" | jq -r '.id')"
  [ -n "$mr_id" ] && [ "$mr_id" != null ] || return 1

  # The selected pilot must exercise the complete review loop, not only the
  # happy-path commit/MR path.  Both independently scoped agents receive the
  # same kind of factual feedback, resume the same Agent Run, and publish a
  # correction against the exact previous tip.  REST is used only for the
  # operator-side read of durable feedback; all agent-side mutations remain
  # MCP calls through the run-scoped grant.
  if [ "${PHASE9_FEEDBACK_LOOP:-0}" = "1" ]; then
    failed_check="$(mcp_call_as "$token" "$session" post_check_run "$(jq -n \
      --arg repo "$repo" --arg run "$run_id" --arg mr "$mr_id" --arg sha "$commit" --arg model "$model" \
      '{repo_id:$repo,agent_run_id:$run,mr_id:$mr,sha:$sha,context:"agent/spec-contract",status:"completed",conclusion:"failure",details_json:{requirement:"REQ-REL-MULTI-001",finding:("contract boundary is not covered by "+$model)}}')")" || return 1
    echo "$failed_check" >"$ARTIFACT_DIR/$label-failed-check.json"
    echo "$failed_check" | jq -e --arg sha "$commit" '.sha == $sha and .conclusion == "failure"' >/dev/null || return 1
    requested="$(mcp_call_as "$token" "$session" submit_review "$(jq -n \
      --arg repo "$repo" --arg run "$run_id" --arg mr "$mr_id" --arg model "$model" \
      '{repo_id:$repo,agent_run_id:$run,mr_id:$mr,state:"changes_requested",model_id:$model,prompt_hash:"phase9-multirepo-feedback"}')")" || return 1
    echo "$requested" >"$ARTIFACT_DIR/$label-changes-requested-review.json"
    feedback='[]'
    run_state='{}'
    feedback_found=0
    poll=0
    while [ "$poll" -lt 20 ]; do
      feedback="$(curl -sf "$BASE/repos/$repo/agent-runs/$run_id/feedback" -H "$AUTH" 2>/dev/null || echo '[]')"
      run_state="$(curl -sf "$BASE/repos/$repo/agent-runs/$run_id" -H "$AUTH" 2>/dev/null || echo '{}')"
      if echo "$feedback" | jq -e 'length == 2 and any(.[]; .topic == "check-run-completed") and any(.[]; .topic == "review-submitted")' >/dev/null 2>&1 \
        && echo "$run_state" | jq -e '.status == "waiting_feedback"' >/dev/null 2>&1; then
        feedback_found=1
        break
      fi
      poll=$((poll + 1)); sleep 1
    done
    echo "$feedback" >"$ARTIFACT_DIR/$label-feedback.json"
    echo "$run_state" >"$ARTIFACT_DIR/$label-run-waiting-feedback.json"
    [ "$feedback_found" = "1" ] || return 1
    resumed="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n \
      --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"running",summary:"Feedback acknowledged; correction work resumed"}')")" || return 1
    echo "$resumed" >"$ARTIFACT_DIR/$label-run-resumed.json"
    echo "$resumed" | jq -e '.status == "running"' >/dev/null || return 1
    correction="$(mcp_call_as "$token" "$session" commit_workspace_changes "$(jq -n \
      --arg repo "$repo" --arg workspace "$WORKSPACE_ID" --arg run "$run_id" --arg expected "$commit" --arg file "$file" --arg model "$model" \
      --arg content "$text corrected after review\n" --arg msg "fix: cover contract boundary after feedback ($label)" \
      '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:$file,content:$content}],message:$msg,author_name:$model,author_email:(($model+"@pilot.example")),model_id:$model,prompt_hash:"phase9-multirepo-feedback-correction"}')")" || return 1
    echo "$correction" >"$ARTIFACT_DIR/$label-correction-commit.json"
    correction_sha="$(echo "$correction" | jq -r '.commit')"
    [ -n "$correction_sha" ] && [ "$correction_sha" != null ] || return 1
    echo "$correction" | jq -e --arg previous "$commit" '.previous_commit == $previous' >/dev/null || return 1
    recheck="$(mcp_call_as "$token" "$session" post_check_run "$(jq -n \
      --arg repo "$repo" --arg run "$run_id" --arg mr "$mr_id" --arg sha "$correction_sha" \
      '{repo_id:$repo,agent_run_id:$run,mr_id:$mr,sha:$sha,context:"agent/spec-contract",status:"completed",conclusion:"success",details_json:{requirement:"REQ-REL-MULTI-001",finding:"contract boundary is covered after correction"}}')")" || return 1
    echo "$recheck" >"$ARTIFACT_DIR/$label-successful-recheck.json"
    echo "$recheck" | jq -e --arg sha "$correction_sha" '.sha == $sha and .conclusion == "success"' >/dev/null || return 1
    feedback_after="$(mcp_call_as "$token" "$session" get_merge_request_feedback "$(jq -n --arg repo "$repo" --arg mr "$mr_id" '{repo_id:$repo,mr_id:$mr}')")" || return 1
    echo "$feedback_after" >"$ARTIFACT_DIR/$label-feedback-after-recheck.json"
    echo "$feedback_after" | jq -e --arg sha "$correction_sha" '.source_tip == $sha and any(.checks[]; .sha == $sha and .conclusion == "success")' >/dev/null || return 1
    jq -n --arg initial "$commit" --arg correction "$correction_sha" --arg run "$run_id" --arg mr "$mr_id" \
      '{agent_run_id:$run,merge_request_id:$mr,initial_commit_sha:$initial,correction_commit_sha:$correction,feedback_routed:true,waiting_feedback:true,recheck_success:true}' \
      >"$ARTIFACT_DIR/$label-feedback-summary.json"
  fi

  complete="$(mcp_call_as "$token" "$session" complete_task "$(jq -n --arg repo "$repo" --arg task "$task" '{repo_id:$repo,task_id:$task}')")" || return 1
  echo "$complete" >"$ARTIFACT_DIR/$label-task-completed.json"
  echo "$complete" | jq -e '.status == "done"' >/dev/null || return 1
  finished="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" --arg mr "$mr_id" '{repo_id:$repo,run_id:$run,status:"completed",summary:("External harness opened Merge Request "+$mr),outcome:"completed"}')")" || return 1
  echo "$finished" >"$ARTIFACT_DIR/$label-run-completed.json"
  echo "$finished" | jq -e '.status == "completed"' >/dev/null || return 1
  end_ms="$(date +%s%3N)"
  jq -n --arg label "$label" --arg repo "$repo" --arg run "$run_id" --arg task "$task" --arg rc "$rc" --arg branch "$branch" --arg commit "$commit" --arg mr "$mr_id" --arg start "$start_ms" --arg end "$end_ms" \
    --arg correction "$(if [ "${PHASE9_FEEDBACK_LOOP:-0}" = "1" ]; then jq -r '.correction_commit_sha' "$ARTIFACT_DIR/$label-feedback-summary.json"; else printf ''; fi)" \
    '{agent:$label,repo_id:$repo,agent_run_id:$run,agent_task_id:$task,repository_change_id:$rc,branch:$branch,commit:$commit,merge_request_id:$mr,correction_commit:(if $correction == "" then null else $correction end),start_ms:($start|tonumber),end_ms:($end|tonumber)}' >"$ARTIFACT_DIR/$label-window.json"
}

run_pilot_agent "pilot-agent-one" "$RUN_ONE_TOKEN" "$PILOT_SESSION_ONE" "$RUN_ONE_ID" "$TARGET_REPO_ID" "$TASK_ONE" "$RC_ONE" \
  "tests/pilot-agent-a.txt" "REQ-REL-MULTI-001: target service contract slice\n" "codex-pilot-agent-a" "pilot-multi-repo-agent-a" "pilot-multi-repo-prompt-a" &
PILOT_ONE_PID=$!
run_pilot_agent "pilot-agent-two" "$RUN_TWO_TOKEN" "$PILOT_SESSION_TWO" "$RUN_TWO_ID" "$DEPENDENT_REPO_ID" "$TASK_TWO" "$RC_TWO" \
  "tests/pilot-agent-b.txt" "REQ-REL-MULTI-001: dependent service contract slice\n" "codex-pilot-agent-b" "pilot-multi-repo-agent-b" "pilot-multi-repo-prompt-b" &
PILOT_TWO_PID=$!
if ! wait "$PILOT_ONE_PID"; then fail "first independent Agent Run workflow failed"; fi
if ! wait "$PILOT_TWO_PID"; then fail "second independent Agent Run workflow failed"; fi

if [ "${PHASE9_FEEDBACK_LOOP:-0}" = "1" ]; then
  jq -e '.feedback_routed and .waiting_feedback and .recheck_success and .correction_commit_sha != null' "$ARTIFACT_DIR/pilot-agent-one-feedback-summary.json" >/dev/null \
    || fail "first selected pilot Agent Run did not complete feedback/correction loop"
  jq -e '.feedback_routed and .waiting_feedback and .recheck_success and .correction_commit_sha != null' "$ARTIFACT_DIR/pilot-agent-two-feedback-summary.json" >/dev/null \
    || fail "second selected pilot Agent Run did not complete feedback/correction loop"
  pass "both selected pilot Agent Runs routed feedback, resumed, corrected, and passed recheck"
fi

ONE_START="$(jq -r '.start_ms' "$ARTIFACT_DIR/pilot-agent-one-window.json")"
ONE_END="$(jq -r '.end_ms' "$ARTIFACT_DIR/pilot-agent-one-window.json")"
TWO_START="$(jq -r '.start_ms' "$ARTIFACT_DIR/pilot-agent-two-window.json")"
TWO_END="$(jq -r '.end_ms' "$ARTIFACT_DIR/pilot-agent-two-window.json")"
[ "$ONE_START" -lt "$TWO_END" ] && [ "$TWO_START" -lt "$ONE_END" ] || fail "two durable Agent Run windows did not overlap"
ONE_MR="$(jq -r '.merge_request_id' "$ARTIFACT_DIR/pilot-agent-one-window.json")"
TWO_MR="$(jq -r '.merge_request_id' "$ARTIFACT_DIR/pilot-agent-two-window.json")"
ONE_COMMIT="$(jq -r '.commit' "$ARTIFACT_DIR/pilot-agent-one-window.json")"
TWO_COMMIT="$(jq -r '.commit' "$ARTIFACT_DIR/pilot-agent-two-window.json")"
[ "$ONE_COMMIT" != "$TWO_COMMIT" ] || fail "two independent Agent Runs produced the same commit"
pass "two separately scoped Agent Runs produced overlapping, distinct commits and MRs"

OWNER_ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg repo "$TARGET_REPO_ID" '{repo_id:$repo,limit:100}')")" || fail "could not read first repository Agent Activity"
echo "$OWNER_ACTIVITY" >"$ARTIFACT_DIR/pilot-agent-activity-one.json"
AGENT_RUNS_ONE="$(curl -sf "$BASE/repos/$TARGET_REPO_ID/agent-runs?limit=20" -H "$AUTH")" || fail "could not read first repository Agent Runs"
AGENT_RUNS_TWO="$(curl -sf "$BASE/repos/$DEPENDENT_REPO_ID/agent-runs?limit=20" -H "$AUTH")" || fail "could not read second repository Agent Runs"
echo "$AGENT_RUNS_ONE" >"$ARTIFACT_DIR/pilot-agent-runs-one.json"
echo "$AGENT_RUNS_TWO" >"$ARTIFACT_DIR/pilot-agent-runs-two.json"
echo "$AGENT_RUNS_ONE" | jq -e --arg run "$RUN_ONE_ID" 'any(.[]; .id == $run and .status == "completed" and .repository_change_id != null and .agent_task_id != null)' >/dev/null || fail "first Agent Run is not visible as completed"
echo "$AGENT_RUNS_TWO" | jq -e --arg run "$RUN_TWO_ID" 'any(.[]; .id == $run and .status == "completed" and .repository_change_id != null and .agent_task_id != null)' >/dev/null || fail "second Agent Run is not visible as completed"
echo "$OWNER_ACTIVITY" | jq -e --arg run "$RUN_ONE_ID" --arg commit "$ONE_COMMIT" --arg mr "$ONE_MR" 'any(.result.structuredContent.entries[]; .agent_run_id == $run and .commit_sha == $commit) and any(.result.structuredContent.entries[]; .agent_run_id == $run and .merge_request_id == $mr)' >/dev/null || fail "first Agent Run provenance is missing commit/MR links"
pass "REST and MCP expose both completed runs with commit and MR provenance"

OUT_OF_SCOPE="$(mcp_call_as "$PAT_ONE_TOKEN" "$PILOT_SESSION_ONE" get_file_content "$(jq -n --arg repo "$DEPENDENT_REPO_ID" '{repo_id:$repo,path:"contract.txt"}')")" || true
echo "$OUT_OF_SCOPE" >"$ARTIFACT_DIR/pilot-agent-one-out-of-scope.json"
echo "$OUT_OF_SCOPE" | jq -e '.error != null' >/dev/null || fail "first scoped Agent Run read another repository"
pass "first scoped Agent Run is denied when it requests the second repository"

curl -sf -X DELETE "$BASE/pats/$PAT_ONE_ID" -H "$AUTH" >/dev/null || fail "first pilot grant revocation failed"
curl -sf -X DELETE "$BASE/pats/$PAT_TWO_ID" -H "$AUTH" >/dev/null || fail "second pilot grant revocation failed"
PILOT_REVOKED="$(mcp_call_as "$PAT_ONE_TOKEN" "$PILOT_SESSION_ONE" get_agent_run "$(jq -n --arg repo "$TARGET_REPO_ID" --arg run "$RUN_ONE_ID" '{repo_id:$repo,run_id:$run}')")" || true
echo "$PILOT_REVOKED" >"$ARTIFACT_DIR/pilot-agent-one-revoked.json"
echo "$PILOT_REVOKED" | jq -e '.error != null' >/dev/null || fail "revoked first pilot grant was still accepted"
pass "finished Agent Run grants are revoked and rejected on the next MCP call"

jq -n --argjson base "$(cat "$ARTIFACT_DIR/manifest.json")" --arg change "$SPEC_CHANGE_ID" --arg rc1 "$RC_ONE" --arg rc2 "$RC_TWO" \
  --arg task1 "$TASK_ONE" --arg task2 "$TASK_TWO" --arg run1 "$RUN_ONE_ID" --arg run2 "$RUN_TWO_ID" --arg mr1 "$ONE_MR" --arg mr2 "$TWO_MR" --arg commit1 "$ONE_COMMIT" --arg commit2 "$TWO_COMMIT" \
  --arg one_start "$ONE_START" --arg one_end "$ONE_END" --arg two_start "$TWO_START" --arg two_end "$TWO_END" \
  '$base + {pilot:{spec_change_id:$change,repository_changes:[{repository_change_id:$rc1,agent_task_id:$task1,agent_run_id:$run1,merge_request_id:$mr1,commit:$commit1},{repository_change_id:$rc2,agent_task_id:$task2,agent_run_id:$run2,merge_request_id:$mr2,commit:$commit2}],parallel:true,overlap:true,windows:[{agent:"pilot-agent-one",start_ms:($one_start|tonumber),end_ms:($one_end|tonumber)},{agent:"pilot-agent-two",start_ms:($two_start|tonumber),end_ms:($two_end|tonumber)}]}}' \
  >"$ARTIFACT_DIR/manifest.json"

jq -n --argjson base "$(cat "$ARTIFACT_DIR/manifest.json")" --arg system "$SYSTEM_ID" --arg spec "$SPEC_ID" --arg spec_sha "$SPEC_SHA" \
  --argjson snapshots "$(cat "$ARTIFACT_DIR/snapshots.json")" \
  '$base + {system_id:$system,spec_repo_id:$spec,spec_commit:$spec_sha,implementation_repo_count:3,snapshot_count:($snapshots|length),snapshots:$snapshots,fixture_mode:(env.UPSTREAM_REMOTE_1 == null)}' \
  >"$ARTIFACT_DIR/manifest.json"

jq -n --arg scenario phase9-multirepo-pilot --argjson passed "$PASS" --argjson failed "$FAIL" \
  '{scenario:$scenario,status:(if $failed == 0 then "passed" else "failed" end),passed:$passed,failed:$failed}' \
  >"$ARTIFACT_DIR/result.json"

echo
echo "Scenario complete: $PASS checks passed"
echo "System: $SYSTEM_ID"
echo "Evidence: $ARTIFACT_DIR"
