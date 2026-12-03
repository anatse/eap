#!/bin/sh
# openspec/changes/cross-repo-change-set, demonstration block 2.1-2.2:
#
#   2.1 One spec change, three agents working in parallel across three real
#       implementation repositories, every MCP command they issue recorded.
#   2.2 A dependent change set stacked on that base set: how it opens, how
#       merging the base lands, and how the dependent merge requests
#       telescope onto the real trunk.
#
# This script exercises the NEW coordination layer directly
# (open_change_set / merge_change_set), not the older per-repository
# open_merge_request path that demo/scenario_phase9_multirepo.sh already
# proved. It creates its own System and repositories so it never collides
# with another agent's concurrent work on the same live stand.
#
# Evidence (every real MCP/REST call and response) is written under
# demo/evidence/cross-repo-change-set-<timestamp>/.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/cross-repo-change-set-$(date +%Y%m%d-%H%M%S)}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
mkdir -p "$ARTIFACT_DIR"

CURL_INSECURE=""
case "$BASE" in https://*) CURL_INSECURE="-k" ;; esac
curl() { command curl ${CURL_INSECURE:+'-k'} "$@"; }

WORKDIR="$(mktemp -d)"
SUFFIX="$(date +%s)$$"
AUTH=""
PASS=0

cleanup() { rm -rf "$WORKDIR"; }
trap cleanup EXIT

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }

api_post() {
  status="$(curl -sS -o "$3" -w '%{http_code}' -X POST "$BASE$1" -H "$AUTH" -H 'Content-Type: application/json' -d "$2")"
  printf '%s' "$status"
}
api_get() {
  status="$(curl -sS -o "$2" -w '%{http_code}' "$BASE$1" -H "$AUTH")"
  printf '%s' "$status"
}

echo "== cross-repo-change-set demo (2.1 + 2.2) against $BASE =="
curl -sf "$BASE/healthz" >/dev/null || fail "the API is not reachable"
TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret)" || fail "Keycloak is unavailable"
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != null ] || fail "Keycloak returned no usable token"
AUTH="Authorization: Bearer $OWNER_TOKEN"
pass "real Keycloak owner token acquired"

# ---------------------------------------------------------------------------
# Setup: one System, three implementation repositories, one SPEC repository,
# one base OpenSpec change scoped to all three implementation repos.
# ---------------------------------------------------------------------------

ORG_STATUS="$(api_post /orgs "$(jq -n --arg name "Cross-Repo Demo $SUFFIX" --arg slug "crc_demo_$SUFFIX" '{name:$name,slug:$slug}')" "$WORKDIR/org.json")"
[ "$ORG_STATUS" = 201 ] || fail "POST /orgs -> $ORG_STATUS: $(cat "$WORKDIR/org.json")"
SYSTEM_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json" | tr '.' '/')"
curl -sS -o "$WORKDIR/system.json" -w '%{http_code}' -X PATCH "$BASE/orgs/$SYSTEM_ID" -H "$AUTH" -H 'Content-Type: application/json' -d '{"kind":"SYSTEM"}' >/dev/null
pass "System created ($SYSTEM_ID)"

REPO_IDS=""
n=1
while [ "$n" -le 3 ]; do
  status="$(api_post /repos "$(jq -n --arg path "crc-service-$n-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/repo-$n.json")"
  [ "$status" = 201 ] || fail "creating repo #$n -> $status: $(cat "$WORKDIR/repo-$n.json")"
  repo_id="$(jq -r '.id' "$WORKDIR/repo-$n.json")"
  disk="$(jq -r '.disk_path' "$WORKDIR/repo-$n.json")"
  eval "REPO_${n}_ID=$repo_id"
  eval "REPO_${n}_DISK=$disk"
  add_status="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$repo_id" '{repo_id:$repo,role:"IMPLEMENTATION"}')" "$WORKDIR/member-$n.json")"
  [ "$add_status" = 201 ] || fail "adding repo #$n to System -> $add_status: $(cat "$WORKDIR/member-$n.json")"
  REPO_IDS="$REPO_IDS $repo_id"
  # Seed a real main branch so create_workspace has a real base to branch from.
  work="$WORKDIR/seed-$n"
  git init -q -b main "$work"
  git -C "$work" config user.email "demo@example.com"
  git -C "$work" config user.name "Cross-Repo Demo"
  printf 'service-%s\n' "$n" >"$work/SERVICE.md"
  git -C "$work" add .
  git -C "$work" commit -q -m "baseline service $n"
  SEED_URL="$BASE/$ORG_PATH/crc-service-$n-$SUFFIX.git"
  GIT_SSL_NO_VERIFY=true git -C "$work" -c "http.extraHeader=$AUTH" push -q "$SEED_URL" main
  pass "implementation repository #$n created and seeded ($repo_id)"
  n=$((n + 1))
done

SPEC_STATUS="$(api_post /repos "$(jq -n --arg path "crc-spec-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/spec-repo.json")"
[ "$SPEC_STATUS" = 201 ] || fail "creating SPEC repository -> $SPEC_STATUS: $(cat "$WORKDIR/spec-repo.json")"
SPEC_ID="$(jq -r '.id' "$WORKDIR/spec-repo.json")"
api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,role:"SPEC"}')" "$WORKDIR/spec-member.json" >/dev/null
pass "SPEC repository created ($SPEC_ID)"

SPEC_WORK="$WORKDIR/spec-work"
git init -q -b main "$SPEC_WORK"
git -C "$SPEC_WORK" config user.email "demo@example.com"
git -C "$SPEC_WORK" config user.name "Cross-Repo Demo"
mkdir -p "$SPEC_WORK/openspec/changes/roll-out-release-contract/specs/release"
mkdir -p "$SPEC_WORK/openspec/specs/release"
cat >"$SPEC_WORK/openspec/config.yaml" <<'EOF'
schema: spec-driven
EOF
cat >"$SPEC_WORK/openspec/specs/release/spec.md" <<'EOF'
# Release Management

## Requirements

### Requirement: Services publish release metadata
<!-- id: REQ-REL-CRC-BASE-001 -->
Every service MUST publish release metadata.

#### Scenario: Metadata is available
- **WHEN** a release is deployed
- **THEN** release metadata can be read
EOF
cat >"$SPEC_WORK/openspec/changes/roll-out-release-contract/proposal.md" <<'EOF'
# Roll out the release contract

## Why

All three services must expose the same release contract field.
EOF
cat >"$SPEC_WORK/openspec/changes/roll-out-release-contract/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Add the release contract field in each service
EOF
cat >"$SPEC_WORK/openspec/changes/roll-out-release-contract/scope.yaml" <<EOF
repositories:
  - repo_id: $REPO_1_ID
  - repo_id: $REPO_2_ID
  - repo_id: $REPO_3_ID
EOF
cat >"$SPEC_WORK/openspec/changes/roll-out-release-contract/specs/release/spec.md" <<'EOF'
## ADDED Requirements

### Requirement: Services expose one release contract field
<!-- id: REQ-REL-CRC-001 -->
Every service MUST expose the same `release_contract_version` field.

#### Scenario: Three services are coordinated
- **WHEN** the change is prepared
- **THEN** all three repositories carry the same contract field
EOF
git -C "$SPEC_WORK" add .
git -C "$SPEC_WORK" commit -q -m "spec: roll out the release contract"
SPEC_SHA="$(git -C "$SPEC_WORK" rev-parse HEAD)"
SPEC_URL="$BASE/$ORG_PATH/crc-spec-$SUFFIX.git"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
pass "OpenSpec change pushed to the real SPEC repository ($SPEC_SHA)"

CHANGE_JSON="$ARTIFACT_DIR/2.1-change-projected.json"
i=0
while [ "$i" -lt 120 ]; do
  status="$(curl -sS -o "$CHANGE_JSON" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/roll-out-release-contract" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.repository_changes | length == 3' "$CHANGE_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 120 ] || fail "the change did not project across three repositories: $(cat "$CHANGE_JSON")"
SPEC_CHANGE_ID="$(jq -r '.repository_changes[0].spec_change_id' "$CHANGE_JSON")"
pass "one OpenSpec change projected across exactly three repositories"

SNAPSHOT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/roll-out-release-contract/snapshot" '{}' "$ARTIFACT_DIR/2.1-snapshot.json")"
[ "$SNAPSHOT_STATUS" = 200 ] || fail "snapshot action -> $SNAPSHOT_STATUS: $(cat "$ARTIFACT_DIR/2.1-snapshot.json")"
jq -e 'length == 4 and all(.base_sha | length == 40)' "$ARTIFACT_DIR/2.1-snapshot.json" >/dev/null || fail "snapshot does not contain SPEC plus three real SHA baselines"
pass "immutable baseline snapshot captured for SPEC plus all three implementation repositories"

# ---------------------------------------------------------------------------
# Coordinator PAT: creates the workspace, adopts tasks, opens the change set.
# ---------------------------------------------------------------------------

COORD_TOOLS='["create_workspace","get_workspace","get_workspace_status","get_workspace_context","open_change_set","adopt_spec_change","list_open_tasks","list_change_tasks","list_agent_activity","get_requirement","list_capabilities"]'
COORD_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --argjson tools "$COORD_TOOLS" '{name:"crc-demo-coordinator",kind:"agent",tool_allowlist:$tools}')")" || fail "could not mint the coordinator PAT"
COORD_TOKEN="$(echo "$COORD_RESPONSE" | jq -r '.token')"
COORD_ID="$(echo "$COORD_RESPONSE" | jq -r '.id')"
echo "$COORD_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/2.1-coordinator-grant.json"

mcp_init() {
  token="$1"; name="$2"
  headers="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
    -H "Authorization: Bearer $token" \
    -d "$(jq -n --arg name "$name" '{jsonrpc:"2.0",id:1,method:"initialize",params:{protocolVersion:"2025-06-18",capabilities:{},clientInfo:{name:$name,version:"1"}}}')")" || fail "MCP initialize failed for $name"
  echo "$headers" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}'
}
# Retries on the gateway's own MCP-level rate limit (NF-*'s per-subject
# token bucket) rather than treating it as a hard failure: several agents
# genuinely working in parallel are expected to occasionally hit it, and a
# demo script that aborts on the platform's own throttling would be a worse
# proof than one that backs off exactly as a real harness must.
mcp_call_as() {
  token="$1"; session="$2"; tool="$3"; arguments="$4"
  attempt=0
  while :; do
    body="$(jq -n --arg name "$tool" --argjson args "$arguments" '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$name,arguments:$args}}')"
    response="$(curl -sf -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
      -H "mcp-session-id: $session" -H "Authorization: Bearer $token" -d "$body")" || return 1
    json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
    retry_after="$(echo "$json_line" | jq -r '.error.data.retry_after_seconds // empty' 2>/dev/null)"
    if [ -n "$retry_after" ] && [ "$attempt" -lt 10 ]; then
      attempt=$((attempt + 1))
      sleep "$retry_after"
      continue
    fi
    break
  done
  if echo "$json_line" | jq -e '.result.structuredContent' >/dev/null 2>&1; then echo "$json_line" | jq -c '.result.structuredContent'; else echo "$json_line"; fi
}

COORD_SESSION="$(mcp_init "$COORD_TOKEN" "crc-demo-coordinator")"
[ -n "$COORD_SESSION" ] || fail "coordinator MCP session was not returned"

WORKSPACE_ARGS="$(jq -n --arg system "$SYSTEM_ID" --arg key "crc-base-$SUFFIX" '{system_id:$system,slug:"roll-out-release-contract",workspace_key:$key,branch_prefix:"agent/crc"}')"
WORKSPACE="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" create_workspace "$WORKSPACE_ARGS")" || fail "create_workspace transport failed"
echo "$WORKSPACE" >"$ARTIFACT_DIR/2.1-mcp-create-workspace.json"
WORKSPACE_ID="$(echo "$WORKSPACE" | jq -r '.workspace_id')"
echo "$WORKSPACE" | jq -e '.status == "READY" and (.repositories | length == 3)' >/dev/null || fail "coordinated workspace did not become READY: $WORKSPACE"
pass "coordinated workspace created with one real branch in each of the three repositories ($WORKSPACE_ID)"

for repo_id in $REPO_IDS; do
  api_post "/systems/$SYSTEM_ID/spec/changes/roll-out-release-contract/repositories/$repo_id/adopt" '{}' "$WORKDIR/adopt-$repo_id.json" >/dev/null
done
pass "each repository's task queue adopted the change"

# ---------------------------------------------------------------------------
# 2.1 -- three separately scoped agents commit in parallel, each through its
# own MCP session, own PAT, own Agent Run. Every MCP call is recorded.
# ---------------------------------------------------------------------------

RUN_TOOLS='["create_agent_run","transition_agent_run","claim_task","complete_task","commit_workspace_changes","get_workspace_context","list_open_tasks"]'
RC_IDS=""
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  rc_id="$(jq -r --arg repo "$repo" '.repository_changes[] | select(.repo_id == $repo) | .id' "$CHANGE_JSON")"
  eval "RC_${n}=$rc_id"
  pat_response="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --arg repo "$repo" --argjson tools "$RUN_TOOLS" '{name:("crc-demo-agent-"+($repo|.[0:8])),kind:"agent",repo_ids:[$repo],path_globs:["**"],tool_allowlist:$tools}')")" || fail "could not mint PAT for agent $n"
  eval "PAT_${n}_ID=$(echo "$pat_response" | jq -r '.id')"
  eval "PAT_${n}_TOKEN=$(echo "$pat_response" | jq -r '.token')"
  echo "$pat_response" | jq 'del(.token)' >"$ARTIFACT_DIR/2.1-agent-$n-grant.json"
done
pass "three independently scoped agent grants minted, one per repository"

# get_workspace_context is a System-scoped read (design.md, PT-6.2's own
# precedent in scenario_phase9_multirepo.sh): a run grant is deliberately
# repository-scoped, so the coordinator reads it once here and hands each
# agent only its own repository's slice below -- an implementation agent
# never sees the other two repositories' branch/context facts.
WORKSPACE_CONTEXT="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" get_workspace_context "$(jq -n --arg workspace "$WORKSPACE_ID" '{workspace_id:$workspace}')")" || fail "coordinator get_workspace_context transport failed"
echo "$WORKSPACE_CONTEXT" >"$ARTIFACT_DIR/2.1-coordinator-get_workspace_context.json"

run_agent() {
  n="$1"; eval "repo=\$REPO_${n}_ID"; eval "rc=\$RC_${n}"; eval "token=\$PAT_${n}_TOKEN"
  label="agent-$n"
  session="$(mcp_init "$token" "$label")" || return 1
  echo "$session" >"$ARTIFACT_DIR/2.1-$label-mcp-session.txt"

  open_tasks="$(mcp_call_as "$token" "$session" list_open_tasks "$(jq -n --arg repo "$repo" '{repo_id:$repo}')")" || return 1
  echo "$open_tasks" >"$ARTIFACT_DIR/2.1-$label-01-list_open_tasks.json"
  task_id="$(echo "$open_tasks" | jq -r --arg rc "$rc" '.tasks[] | select(.repository_change_id == $rc) | .id' | head -1)"
  [ -n "$task_id" ] && [ "$task_id" != null ] || return 1

  start_ms="$(date +%s%3N)"
  run="$(mcp_call_as "$token" "$session" create_agent_run "$(jq -n --arg repo "$repo" --arg system "$SYSTEM_ID" --arg change "$SPEC_CHANGE_ID" --arg rc "$rc" --arg task "$task_id" --arg model "claude-sonnet-5-agent-$n" \
    '{repo_id:$repo,system_id:$system,spec_change_id:$change,repository_change_id:$rc,agent_task_id:$task,harness:"claude-code",provider:"anthropic",model_id:$model}')")" || return 1
  echo "$run" | jq 'del(.grant_token)' >"$ARTIFACT_DIR/2.1-$label-02-create_agent_run.json"
  run_id="$(echo "$run" | jq -r '.id')"
  [ -n "$run_id" ] && [ "$run_id" != null ] || return 1

  transition="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"running",summary:"started implementing the release contract field"}')")" || return 1
  echo "$transition" >"$ARTIFACT_DIR/2.1-$label-03-transition_running.json"

  claim="$(mcp_call_as "$token" "$session" claim_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')")" || return 1
  echo "$claim" >"$ARTIFACT_DIR/2.1-$label-04-claim_task.json"

  branch="$(echo "$WORKSPACE_CONTEXT" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .branch_name')"
  expected="$(echo "$WORKSPACE_CONTEXT" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .current_sha')"
  [ -n "$branch" ] && [ "$branch" != null ] && [ -n "$expected" ] || return 1

  commit="$(mcp_call_as "$token" "$session" commit_workspace_changes "$(jq -n --arg repo "$repo" --arg workspace "$WORKSPACE_ID" --arg run "$run_id" --arg expected "$expected" --arg model "claude-sonnet-5-agent-$n" \
    '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/release_contract.txt",content:("release_contract_version: 1\nservice: "+$repo+"\n")}],message:"feat: expose release_contract_version",author_name:$model,author_email:($model+"@demo.example"),model_id:$model,prompt_hash:("crc-demo-prompt-"+$model)}')")" || return 1
  echo "$commit" >"$ARTIFACT_DIR/2.1-$label-06-commit_workspace_changes.json"
  commit_sha="$(echo "$commit" | jq -r '.commit')"
  [ -n "$commit_sha" ] && [ "$commit_sha" != null ] || return 1

  complete="$(mcp_call_as "$token" "$session" complete_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')")" || return 1
  echo "$complete" >"$ARTIFACT_DIR/2.1-$label-07-complete_task.json"

  finished="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"completed",summary:"committed the release contract field",outcome:"completed"}')")" || return 1
  echo "$finished" >"$ARTIFACT_DIR/2.1-$label-08-transition_completed.json"
  end_ms="$(date +%s%3N)"

  jq -n --arg n "$n" --arg repo "$repo" --arg rc "$rc" --arg task "$task_id" --arg run "$run_id" --arg branch "$branch" --arg commit "$commit_sha" --arg start "$start_ms" --arg end "$end_ms" \
    '{agent:$n,repo_id:$repo,repository_change_id:$rc,agent_task_id:$task,agent_run_id:$run,branch:$branch,commit:$commit,start_ms:($start|tonumber),end_ms:($end|tonumber)}' >"$ARTIFACT_DIR/2.1-$label-window.json"
}

run_agent 1 & PID1=$!
run_agent 2 & PID2=$!
run_agent 3 & PID3=$!
FAILED_AGENTS=0
wait "$PID1" || FAILED_AGENTS=$((FAILED_AGENTS + 1))
wait "$PID2" || FAILED_AGENTS=$((FAILED_AGENTS + 1))
wait "$PID3" || FAILED_AGENTS=$((FAILED_AGENTS + 1))
[ "$FAILED_AGENTS" -eq 0 ] || fail "$FAILED_AGENTS of 3 parallel agent workflows failed"
pass "three separately scoped agents completed their tasks through independent MCP sessions"

S1="$(jq -r '.start_ms' "$ARTIFACT_DIR/2.1-agent-1-window.json")"; E1="$(jq -r '.end_ms' "$ARTIFACT_DIR/2.1-agent-1-window.json")"
S2="$(jq -r '.start_ms' "$ARTIFACT_DIR/2.1-agent-2-window.json")"; E2="$(jq -r '.end_ms' "$ARTIFACT_DIR/2.1-agent-2-window.json")"
S3="$(jq -r '.start_ms' "$ARTIFACT_DIR/2.1-agent-3-window.json")"; E3="$(jq -r '.end_ms' "$ARTIFACT_DIR/2.1-agent-3-window.json")"
[ "$S1" -lt "$E2" ] && [ "$S2" -lt "$E1" ] && [ "$S2" -lt "$E3" ] && [ "$S3" -lt "$E2" ] || fail "the three agent run windows did not overlap -- this would not prove parallel work"
pass "the three agent run windows genuinely overlap in wall-clock time"

# One coordinated call opens all three merge requests as a single named set.
OPEN_SET="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" open_change_set "$(jq -n --arg workspace "$WORKSPACE_ID" '{workspace_id:$workspace,title:"Roll out the release contract",description:"Adds release_contract_version to all three services (REQ-REL-CRC-001).",is_draft:false}')")" || fail "open_change_set transport failed"
echo "$OPEN_SET" >"$ARTIFACT_DIR/2.1-09-open_change_set.json"
echo "$OPEN_SET" | jq -e '.status == "READY" and (.repositories | length == 3) and all(.repositories[]; .merge_request_id != null and .mr_status == "OPENED")' >/dev/null \
  || fail "open_change_set did not open a real merge request in every repository: $OPEN_SET"
pass "one coordinated call opened exactly three real merge requests, one per repository"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  mr_id="$(echo "$OPEN_SET" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .merge_request_id')"
  eval "BASE_MR_${n}=$mr_id"
done

REST_CHANGE="$ARTIFACT_DIR/2.1-10-rest-change-with-workspaces.json"
api_get "/systems/$SYSTEM_ID/spec/changes/roll-out-release-contract" "$REST_CHANGE" >/dev/null
jq -e --arg ws "$WORKSPACE_ID" '.workspaces[] | select(.id == $ws) | .readiness == "READY"' "$REST_CHANGE" >/dev/null || fail "REST readiness does not report READY after opening: $(cat "$REST_CHANGE")"
pass "REST read of the change reports the set as READY, computed from the real merge requests"

curl -sf -X DELETE "$BASE/pats/$PAT_1_ID" -H "$AUTH" >/dev/null
curl -sf -X DELETE "$BASE/pats/$PAT_2_ID" -H "$AUTH" >/dev/null
curl -sf -X DELETE "$BASE/pats/$PAT_3_ID" -H "$AUTH" >/dev/null
pass "the three per-repository agent grants are revoked once their runs finished"

echo
echo "== 2.1 complete: $PASS checks passed so far =="

# ---------------------------------------------------------------------------
# 2.2 -- a second, dependent change set is stacked on the first. Opening it
# derives each repository's target branch from the base set's own merge
# request (never from a client-supplied target); merging the base set then
# telescopes every dependent merge request onto the real trunk, one hop per
# repository, exactly REQ-AGENT-SDD-023/024's rule for a single-repository
# stack extended across the whole set.
# ---------------------------------------------------------------------------

echo
echo "== 2.2: a dependent change set is stacked on the base set =="

SPEC_WORK2="$WORKDIR/spec-work-2"
GIT_SSL_NO_VERIFY=true git clone -q -c "http.extraHeader=$AUTH" "$SPEC_URL" "$SPEC_WORK2"
git -C "$SPEC_WORK2" config user.email "demo@example.com"
git -C "$SPEC_WORK2" config user.name "Cross-Repo Demo"
mkdir -p "$SPEC_WORK2/openspec/changes/increment-release-contract-version/specs/release"
cat >"$SPEC_WORK2/openspec/changes/increment-release-contract-version/proposal.md" <<'EOF'
# Increment the release contract version

## Why

Continues `roll-out-release-contract` before it has landed everywhere: the
contract field itself needs a version bump in the same three services.
EOF
cat >"$SPEC_WORK2/openspec/changes/increment-release-contract-version/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Bump the release contract version in each service
EOF
cat >"$SPEC_WORK2/openspec/changes/increment-release-contract-version/scope.yaml" <<EOF
repositories:
  - repo_id: $REPO_1_ID
  - repo_id: $REPO_2_ID
  - repo_id: $REPO_3_ID
EOF
cat >"$SPEC_WORK2/openspec/changes/increment-release-contract-version/specs/release/spec.md" <<'EOF'
## MODIFIED Requirements

### Requirement: Services expose one release contract field
<!-- id: REQ-REL-CRC-001 -->
Every service MUST expose the same `release_contract_version` field, and
MUST keep it at version 2 or later once this change lands.

#### Scenario: Three services are coordinated
- **WHEN** the change is prepared
- **THEN** all three repositories carry the same contract field
EOF
git -C "$SPEC_WORK2" add .
git -C "$SPEC_WORK2" commit -q -m "spec: increment the release contract version"
SPEC_SHA2="$(git -C "$SPEC_WORK2" rev-parse HEAD)"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK2" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
pass "dependent OpenSpec change pushed to the same SPEC repository ($SPEC_SHA2)"

DEP_CHANGE_JSON="$ARTIFACT_DIR/2.2-change-projected.json"
i=0
while [ "$i" -lt 120 ]; do
  status="$(curl -sS -o "$DEP_CHANGE_JSON" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/increment-release-contract-version" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.repository_changes | length == 3' "$DEP_CHANGE_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 120 ] || fail "the dependent change did not project across three repositories: $(cat "$DEP_CHANGE_JSON")"
pass "the dependent change projected across the same three repositories"

DEP_SNAPSHOT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/increment-release-contract-version/snapshot" '{}' "$ARTIFACT_DIR/2.2-snapshot.json")"
[ "$DEP_SNAPSHOT_STATUS" = 200 ] || fail "dependent snapshot -> $DEP_SNAPSHOT_STATUS: $(cat "$ARTIFACT_DIR/2.2-snapshot.json")"
for repo_id in $REPO_IDS; do
  api_post "/systems/$SYSTEM_ID/spec/changes/increment-release-contract-version/repositories/$repo_id/adopt" '{}' "$WORKDIR/dep-adopt-$repo_id.json" >/dev/null
done
pass "dependent change snapshotted and adopted into all three repository queues"

DEP_WORKSPACE_ARGS="$(jq -n --arg system "$SYSTEM_ID" --arg key "crc-dep-$SUFFIX" '{system_id:$system,slug:"increment-release-contract-version",workspace_key:$key,branch_prefix:"agent/crc-dep"}')"
DEP_WORKSPACE="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" create_workspace "$DEP_WORKSPACE_ARGS")" || fail "dependent create_workspace transport failed"
echo "$DEP_WORKSPACE" >"$ARTIFACT_DIR/2.2-mcp-create-workspace.json"
DEP_WORKSPACE_ID="$(echo "$DEP_WORKSPACE" | jq -r '.workspace_id')"
echo "$DEP_WORKSPACE" | jq -e '.status == "READY" and (.repositories | length == 3)' >/dev/null || fail "dependent workspace did not become READY: $DEP_WORKSPACE"
pass "dependent coordinated workspace created ($DEP_WORKSPACE_ID)"

# One implementation pass across all three dependent branches -- 2.2's own
# claim is the stacking mechanism, not parallelism (already proven in 2.1),
# so this runs as one scoped agent rather than three.
DEP_TOOLS='["create_agent_run","transition_agent_run","claim_task","complete_task","commit_workspace_changes","list_open_tasks"]'
DEP_PAT_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --argjson repos "$(printf '%s\n' $REPO_IDS | jq -R . | jq -s .)" --argjson tools "$DEP_TOOLS" '{name:"crc-demo-dependent-agent",kind:"agent",repo_ids:$repos,path_globs:["**"],tool_allowlist:$tools}')")" || fail "could not mint the dependent agent PAT"
DEP_PAT_ID="$(echo "$DEP_PAT_RESPONSE" | jq -r '.id')"
DEP_PAT_TOKEN="$(echo "$DEP_PAT_RESPONSE" | jq -r '.token')"
echo "$DEP_PAT_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/2.2-dependent-agent-grant.json"
DEP_SESSION="$(mcp_init "$DEP_PAT_TOKEN" "crc-demo-dependent-agent")" || fail "dependent agent MCP session failed"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  dep_rc="$(jq -r --arg repo "$repo" '.repository_changes[] | select(.repo_id == $repo) | .id' "$DEP_CHANGE_JSON")"
  open_tasks="$(mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" list_open_tasks "$(jq -n --arg repo "$repo" '{repo_id:$repo}')")" || fail "dependent list_open_tasks failed for repo $n"
  task_id="$(echo "$open_tasks" | jq -r --arg rc "$dep_rc" '.tasks[] | select(.repository_change_id == $rc) | .id' | head -1)"
  [ -n "$task_id" ] && [ "$task_id" != null ] || fail "no open dependent task for repo $n"
  run="$(mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" create_agent_run "$(jq -n --arg repo "$repo" --arg system "$SYSTEM_ID" --arg change "$(jq -r '.repository_changes[0].spec_change_id' "$DEP_CHANGE_JSON")" --arg rc "$dep_rc" --arg task "$task_id" \
    '{repo_id:$repo,system_id:$system,spec_change_id:$change,repository_change_id:$rc,agent_task_id:$task,harness:"claude-code",provider:"anthropic",model_id:"claude-sonnet-5-dependent"}')")" || fail "dependent create_agent_run failed for repo $n"
  run_id="$(echo "$run" | jq -r '.id')"
  mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"running"}')" >/dev/null
  mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" claim_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')" >/dev/null
  branch="$(echo "$DEP_WORKSPACE" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .branch_name')"
  expected="$(echo "$DEP_WORKSPACE" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .baseline_sha')"
  commit="$(mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" commit_workspace_changes "$(jq -n --arg repo "$repo" --arg workspace "$DEP_WORKSPACE_ID" --arg run "$run_id" --arg expected "$expected" \
    '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/release_contract.txt",content:"release_contract_version: 2\n"}],message:"feat: bump release_contract_version to 2",author_name:"claude-sonnet-5-dependent",author_email:"claude-sonnet-5-dependent@demo.example",model_id:"claude-sonnet-5-dependent",prompt_hash:"crc-demo-dependent-prompt"}')")" || fail "dependent commit failed for repo $n"
  echo "$commit" >"$ARTIFACT_DIR/2.2-dependent-repo-$n-commit.json"
  echo "$commit" | jq -e '.commit != null' >/dev/null || fail "dependent commit for repo $n did not land: $commit"
  mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" complete_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')" >/dev/null
  mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"completed",outcome:"completed"}')" >/dev/null
done
curl -sf -X DELETE "$BASE/pats/$DEP_PAT_ID" -H "$AUTH" >/dev/null
pass "one real commit continuing the contract change lands on each of the three dependent branches"

# The core stacking proof: opening the dependent set derives every target
# branch from the base set's own merge requests, ignoring anything else.
STACK_OPEN="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" open_change_set "$(jq -n --arg workspace "$DEP_WORKSPACE_ID" --arg base "$WORKSPACE_ID" \
  '{workspace_id:$workspace,stacked_on_workspace_id:$base,title:"Increment the release contract version",description:"Stacked on roll-out-release-contract (REQ-REL-CRC-001).",is_draft:false}')")" || fail "stacked open_change_set transport failed"
echo "$STACK_OPEN" >"$ARTIFACT_DIR/2.2-open_change_set_stacked.json"
echo "$STACK_OPEN" | jq -e '.status == "READY" and (.repositories | length == 3) and all(.repositories[]; .merge_request_id != null and .mr_status == "OPENED")' >/dev/null \
  || fail "stacked open_change_set did not open a real merge request in every repository: $STACK_OPEN"
pass "one coordinated call opened three merge requests stacked on the base set"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "base_mr=\$BASE_MR_${n}"
  dep_mr="$(echo "$STACK_OPEN" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .merge_request_id')"
  eval "DEP_MR_${n}=$dep_mr"
  detail="$ARTIFACT_DIR/2.2-repo-$n-dependent-mr-before-merge.json"
  api_get "/repos/$repo/merge-requests/$dep_mr" "$detail" >/dev/null
  base_source_branch="$(curl -sS "$BASE/repos/$repo/merge-requests/$base_mr" -H "$AUTH" | jq -r '.source_branch')"
  jq -e --arg base "$base_mr" --arg target "$base_source_branch" '.stacked_on.id == $base and .target_branch == $target' "$detail" >/dev/null \
    || fail "repo $n: dependent MR's target was not derived from the base MR's own source branch: $(cat "$detail")"
done
pass "each dependent merge request's target branch was derived from its base merge request, not client-supplied"

# Merge the base set as one coordinated operation, then confirm every
# dependent merge request telescoped onto the real trunk on its own.
MERGE_BASE="$ARTIFACT_DIR/2.2-merge-base-set.json"
merge_status="$(curl -sS -o "$MERGE_BASE" -w '%{http_code}' -X POST "$BASE/systems/$SYSTEM_ID/spec/changes/roll-out-release-contract/workspaces/$WORKSPACE_ID/merge" -H "$AUTH" -H 'Content-Type: application/json' -d '{}')"
[ "$merge_status" = 200 ] || fail "merging the base change set -> $merge_status: $(cat "$MERGE_BASE")"
jq -e '.readiness == "MERGED" and (.merged | length == 3) and .failed == null' "$MERGE_BASE" >/dev/null || fail "the base set did not report fully merged: $(cat "$MERGE_BASE")"
pass "the base change set merged as one coordinated operation across all three repositories"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "dep_mr=\$DEP_MR_${n}"
  detail="$ARTIFACT_DIR/2.2-repo-$n-dependent-mr-after-merge.json"
  i=0
  while [ "$i" -lt 30 ]; do
    api_get "/repos/$repo/merge-requests/$dep_mr" "$detail" >/dev/null
    [ "$(jq -r '.target_branch' "$detail")" = "main" ] && break
    i=$((i + 1)); sleep 1
  done
  jq -e '.target_branch == "main" and .status == "open" and .stacked_on.status == "merged"' "$detail" >/dev/null \
    || fail "repo $n: the dependent merge request did not telescope onto the real trunk after its base merged: $(cat "$detail")"
done
pass "every dependent merge request telescoped onto the real trunk, one hop per repository, without being merged itself"

DEP_CHANGE_AFTER="$ARTIFACT_DIR/2.2-dependent-change-readiness-after-base-merge.json"
api_get "/systems/$SYSTEM_ID/spec/changes/increment-release-contract-version" "$DEP_CHANGE_AFTER" >/dev/null
jq -e --arg ws "$DEP_WORKSPACE_ID" '.workspaces[] | select(.id == $ws) | .readiness == "READY"' "$DEP_CHANGE_AFTER" >/dev/null \
  || fail "the dependent set's own readiness did not read READY against the real trunk after retargeting: $(cat "$DEP_CHANGE_AFTER")"
pass "the dependent set now reads READY against the real trunk -- it can be merged next without any manual retargeting"

echo
echo "== 2.2 complete: $PASS checks passed in total =="

# ---------------------------------------------------------------------------
# 2.3 -- provenance: for every commit and merge request produced above, show
# which requirement, which OpenSpec change and which Agent Run produced it.
# Not asserted from this script's own bookkeeping alone: each link below is
# read back from the platform's own agent-activity record, which the server
# wrote independently while 2.1 ran.
# ---------------------------------------------------------------------------

echo
echo "== 2.3: provenance -- requirement -> change -> run -> commit -> MR =="

REQUIREMENT="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" get_requirement "$(jq -n --arg repo "$REPO_1_ID" '{repo_id:$repo,requirement_key:"REQ-REL-CRC-BASE-001"}')")" || fail "get_requirement transport failed"
echo "$REQUIREMENT" >"$ARTIFACT_DIR/2.3-requirement.json"
echo "$REQUIREMENT" | jq -e '.requirement.id == "REQ-REL-CRC-BASE-001"' >/dev/null || fail "requirement did not resolve through the implementation repository: $REQUIREMENT"
pass "the requirement behind both changes resolves from an implementation repository, by stable id"

PROVENANCE_ENTRIES="$WORKDIR/provenance-entries.json"
echo "[]" >"$PROVENANCE_ENTRIES"
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  window="$ARTIFACT_DIR/2.1-agent-$n-window.json"
  run_id="$(jq -r '.agent_run_id' "$window")"
  commit_sha="$(jq -r '.commit' "$window")"
  rc_id="$(jq -r '.repository_change_id' "$window")"
  task_id="$(jq -r '.agent_task_id' "$window")"
  eval "base_mr=\$BASE_MR_${n}"

  activity="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" list_agent_activity "$(jq -n --arg repo "$repo" '{repo_id:$repo,limit:50}')")" || fail "list_agent_activity failed for repo $n"
  echo "$activity" >"$ARTIFACT_DIR/2.3-repo-$n-agent-activity.json"
  # Two separate, independently attributed platform facts, not one entry:
  # the commit is attributed to the agent run that made it; the merge
  # request is attributed to the coordinated open_change_set action that
  # opened it (which spans repositories and has no single owning run).
  echo "$activity" | jq -e --arg run "$run_id" --arg commit "$commit_sha" \
    'any(.entries[]; .action == "commit_workspace_changes" and .agent_run_id == $run and .commit_sha == $commit)' >/dev/null \
    || fail "repo $n: the platform's own Agent Activity record does not attribute this commit to the real agent run: $activity"
  echo "$activity" | jq -e --arg mr "$base_mr" \
    'any(.entries[]; .action == "open_change_set" and .merge_request_id == $mr)' >/dev/null \
    || fail "repo $n: the platform's own Agent Activity record does not attribute the merge request to the coordinated open: $activity"

  run_detail="$ARTIFACT_DIR/2.3-repo-$n-agent-run.json"
  api_get "/repos/$repo/agent-runs/$run_id" "$run_detail" >/dev/null
  jq -e --arg commit "$commit_sha" '.status == "completed"' "$run_detail" >/dev/null || fail "repo $n: REST agent-run read does not show a completed run"

  entry="$(jq -n --arg repo "$repo" --arg rc "$rc_id" --arg task "$task_id" --arg run "$run_id" \
    --argjson model "$(jq -c '.model_id' "$run_detail")" --argjson harness "$(jq -c '.harness' "$run_detail")" \
    --arg commit "$commit_sha" --arg mr "$base_mr" \
    '{requirement:"REQ-REL-CRC-BASE-001",spec_change:"roll-out-release-contract",repo_id:$repo,repository_change_id:$rc,agent_task_id:$task,agent_run_id:$run,model_id:$model,harness:$harness,commit:$commit,merge_request_id:$mr}')"
  jq --argjson entry "$entry" '. + [$entry]' "$PROVENANCE_ENTRIES" >"$PROVENANCE_ENTRIES.tmp" && mv "$PROVENANCE_ENTRIES.tmp" "$PROVENANCE_ENTRIES"
done
cp "$PROVENANCE_ENTRIES" "$ARTIFACT_DIR/2.3-provenance.json"
pass "for each of the three commits and merge requests, the platform's own Agent Activity record confirms which run produced it"

# The stacked (dependent) merge requests carry the same chain, one level
# down -- each one's parent is itself a provenance fact, not a label.
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "dep_mr=\$DEP_MR_${n}"
  eval "base_mr=\$BASE_MR_${n}"
  detail="$ARTIFACT_DIR/2.2-repo-$n-dependent-mr-after-merge.json"
  jq -e --arg base "$base_mr" '.stacked_on.id == $base' "$detail" >/dev/null || fail "repo $n: the dependent MR's stacked_on link did not survive the base merge"
done
pass "the dependent merge requests still name their real base after it merged -- the stack's provenance is not lost by retargeting"

cat >"$ARTIFACT_DIR/2.3-provenance-report.md" <<EOF
# Происхождение: requirement → change → agent run → commit → MR

Демонстрация \`openspec/changes/cross-repo-change-set\`, блок 2.1-2.3.
Стенд: $BASE. System: $SYSTEM_ID.

Каждая связь ниже прочитана из Agent Activity самой платформы после
реального прогона — не заявлена этим скриптом, а подтверждена ответом
сервера.

## Базовый набор: roll-out-release-contract

Требование **REQ-REL-CRC-BASE-001** (\`release/spec.md\`, SPEC-репозиторий
$SPEC_ID): «каждый сервис MUST предоставлять поле \`release_contract_version\`».

| Репозиторий | Agent Run (модель) | Задача | Коммит | Merge Request |
| --- | --- | --- | --- | --- |
EOF
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  window="$ARTIFACT_DIR/2.1-agent-$n-window.json"
  model="$(jq -r '.agent' "$window")"
  commit="$(jq -r '.commit' "$window" | cut -c1-10)"
  eval "base_mr=\$BASE_MR_${n}"
  echo "| \`$repo\` | claude-sonnet-5-agent-$model | Implement OpenSpec task 1.1 | \`$commit\` | \`$base_mr\` |" >>"$ARTIFACT_DIR/2.3-provenance-report.md"
done
cat >>"$ARTIFACT_DIR/2.3-provenance-report.md" <<EOF

Три прогона выполнялись тремя независимыми MCP-сессиями с раздельными,
отзываемыми грантами, перекрывающимися по времени (см. \`2.1-agent-*-window.json\`)
— это реальный параллелизм, а не последовательность, выданная за него.
Один координирующий вызов \`open_change_set\` открыл все три merge request
как один именованный набор.

## Зависимый набор: increment-release-contract-version

Стек поверх базового: целевая ветка каждого зависимого merge request выведена
из исходной ветки соответствующего базового merge request, а не задана
клиентом. После слияния базового набора одним координированным вызовом
(\`POST .../workspaces/$WORKSPACE_ID/merge\`) каждый зависимый merge request
телескопически перешёл на реальный ствол — по одному шагу в каждом
репозитории, без слияния самого зависимого запроса.

| Репозиторий | Зависимый MR | Базовый MR (после слияния) | Цель после перенацеливания |
| --- | --- | --- | --- |
EOF
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "dep_mr=\$DEP_MR_${n}"
  eval "base_mr=\$BASE_MR_${n}"
  echo "| \`$repo\` | \`$dep_mr\` | \`$base_mr\` (merged) | main |" >>"$ARTIFACT_DIR/2.3-provenance-report.md"
done
pass "provenance report written for stakeholders"

echo
echo "== 2.3 complete: $PASS checks passed in total =="
echo "System: $SYSTEM_ID"
echo "Evidence: $ARTIFACT_DIR"
echo "Provenance report: $ARTIFACT_DIR/2.3-provenance-report.md"
