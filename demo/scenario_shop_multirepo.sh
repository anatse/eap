#!/bin/sh
# tasks/improve_25-08.md's own "Демо" section: an online-shop, multi-repo
# microservices narrative (catalog/order/notification, each in its own
# repository) built specifically to showcase the *platform's* real
# coordination features -- not to be a working shop application. Per the
# user's own framing: the individual services are intentionally minimal
# ("фейковую отправку" for the notification -- a printed log line, no real
# broker); what this script actually proves is the Enterprise Git
# Platform's own cross-repo change-set coordination (System, SPEC repo,
# coordinated agent workspace, one merge request per implementation
# repository opened/merged as a single named set, and a dependent set
# stacked on top of it) using exactly the same mechanism (and the same
# `open_change_set`/`merge_change_set` MCP+REST calls) already proven end
# to end by demo/scenario_cross_repo_change_set.sh -- this script is that
# same mechanism with a relatable narrative instead of generic
# "crc-service-N" placeholders, so it reads as a real showcase rather
# than an internal correctness proof.
#
# Evidence (every real MCP/REST call and response, plus a Russian-language
# provenance report for stakeholders) is written under
# demo/evidence/shop-multirepo-<timestamp>/.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/shop-multirepo-$(date +%Y%m%d-%H%M%S)}"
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

echo "== online-shop multi-repo coordination demo against $BASE =="
curl -sf "$BASE/healthz" >/dev/null || fail "the API is not reachable"
TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret)" || fail "Keycloak is unavailable"
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != null ] || fail "Keycloak returned no usable token"
AUTH="Authorization: Bearer $OWNER_TOKEN"
pass "real Keycloak owner token acquired"

# ---------------------------------------------------------------------------
# Setup: one System ("Online Shop Demo"), three real implementation
# repositories (catalog/order/notification, each seeded with a small but
# real starter implementation), one SPEC repository, one base OpenSpec
# change scoped to all three.
# ---------------------------------------------------------------------------

ORG_STATUS="$(api_post /orgs "$(jq -n --arg name "Online Shop Demo $SUFFIX" --arg slug "shop_demo_$SUFFIX" '{name:$name,slug:$slug}')" "$WORKDIR/org.json")"
[ "$ORG_STATUS" = 201 ] || fail "POST /orgs -> $ORG_STATUS: $(cat "$WORKDIR/org.json")"
SYSTEM_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json" | tr '.' '/')"
curl -sS -o "$WORKDIR/system.json" -w '%{http_code}' -X PATCH "$BASE/orgs/$SYSTEM_ID" -H "$AUTH" -H 'Content-Type: application/json' -d '{"kind":"SYSTEM"}' >/dev/null
pass "System created ($SYSTEM_ID)"

# repo leaf name -> starter file content, matching tasks/improve_25-08.md's
# own spec (product catalog, an order service that looks the product up
# and "publishes" order_created, a notification service that just logs
# it) -- real, readable code, deliberately minimal: this is a showcase of
# the *platform's* coordination, not a working shop.
seed_service() {
  n="$1"; leaf="$2"; file="$3"; content="$4"

  status="$(api_post /repos "$(jq -n --arg path "$leaf-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/repo-$n.json")"
  [ "$status" = 201 ] || fail "creating repo #$n ($leaf) -> $status: $(cat "$WORKDIR/repo-$n.json")"
  repo_id="$(jq -r '.id' "$WORKDIR/repo-$n.json")"
  eval "REPO_${n}_ID=$repo_id"
  add_status="$(api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$repo_id" '{repo_id:$repo,role:"IMPLEMENTATION"}')" "$WORKDIR/member-$n.json")"
  [ "$add_status" = 201 ] || fail "adding repo #$n to System -> $add_status: $(cat "$WORKDIR/member-$n.json")"
  REPO_IDS="$REPO_IDS $repo_id"

  work="$WORKDIR/seed-$n"
  git init -q -b main "$work"
  git -C "$work" config user.email "demo@example.com"
  git -C "$work" config user.name "Online Shop Demo"
  mkdir -p "$work/$(dirname "$file")"
  printf '%s' "$content" >"$work/$file"
  # A real, pre-existing stub -- not an empty placeholder -- so that both
  # the base and dependent change sets' later edits to src/correlation.py
  # are genuine MODIFY operations against one shared ancestor, not two
  # independent branches each ADDing the same new path with different
  # content. Two independent adds have no common version for git to
  # three-way-merge against, so telescoping a dependent MR onto main after
  # the base merges hits a real, unavoidable add/add conflict -- found
  # live running this exact script. Seeding the file up front is the fix,
  # not a platform change: this is how a real stacked change actually
  # avoids the conflict in practice too (start from the same file).
  mkdir -p "$work/src"
  printf '%s' '"""Correlation id support (placeholder; REQ-SHOP-CORR-001 will fill this in).

Every service will carry a correlation_id so a single order can be traced
across the catalog, order, and notification services.
"""
' >"$work/src/correlation.py"
  git -C "$work" add .
  git -C "$work" commit -q -m "feat: initial $leaf implementation"
  SEED_URL="$BASE/$ORG_PATH/$leaf-$SUFFIX.git"
  GIT_SSL_NO_VERIFY=true git -C "$work" -c "http.extraHeader=$AUTH" push -q "$SEED_URL" main
  pass "$leaf repository created and seeded ($repo_id)"
}

REPO_IDS=""
seed_service 1 "shop-catalog-service" "app.py" '"""Catalog service -- an in-memory product list (tasks/improve_25-08.md)."""

PRODUCTS = {
    1: {"id": 1, "name": "Laptop", "price": 50000},
    2: {"id": 2, "name": "Mouse", "price": 1500},
}


def get_product(product_id):
    """Returns the product dict, or None if it does not exist."""
    return PRODUCTS.get(product_id)
'
seed_service 2 "shop-order-service" "app.py" 'import time

"""Order service -- looks the product up in the catalog, computes the
total, and "publishes" order_created. The publish step is deliberately a
log line, not a real broker connection: this demo showcases the git
platform'"'"'s own multi-repo coordination, not a working message bus."""

_NEXT_ORDER_ID = 100


def create_order(get_product, product_id, quantity):
    global _NEXT_ORDER_ID
    product = get_product(product_id)
    if product is None:
        raise ValueError(f"product {product_id} not found")
    _NEXT_ORDER_ID += 1
    order = {
        "order_id": _NEXT_ORDER_ID,
        "product_name": product["name"],
        "quantity": quantity,
        "total_price": product["price"] * quantity,
        "status": "created",
    }
    publish_order_created(order)
    return order


def publish_order_created(order):
    # Fake publish -- see this file'"'"'s own module doc.
    print(f"[EVENT order_created] {order} at {time.time()}")
'
seed_service 3 "shop-notification-service" "app.py" '"""Notification service -- consumes order_created and logs a fake
notification (tasks/improve_25-08.md: "имитирует отправку SMS/Email
путем вывода красивого лога в консоль")."""


def handle_order_created(event):
    print(
        f"[NOTIFICATION] Order #{event[\"order_id\"]} confirmed! "
        f"Amount due: {event[\"total_price\"]}"
    )
'

SPEC_STATUS="$(api_post /repos "$(jq -n --arg path "shop-spec-$SUFFIX" --arg org "$SYSTEM_ID" '{path:$path,org_id:$org}')" "$WORKDIR/spec-repo.json")"
[ "$SPEC_STATUS" = 201 ] || fail "creating SPEC repository -> $SPEC_STATUS: $(cat "$WORKDIR/spec-repo.json")"
SPEC_ID="$(jq -r '.id' "$WORKDIR/spec-repo.json")"
api_post "/orgs/$SYSTEM_ID/system-repositories" "$(jq -n --arg repo "$SPEC_ID" '{repo_id:$repo,role:"SPEC"}')" "$WORKDIR/spec-member.json" >/dev/null
pass "SPEC repository created ($SPEC_ID)"

SPEC_WORK="$WORKDIR/spec-work"
git init -q -b main "$SPEC_WORK"
git -C "$SPEC_WORK" config user.email "demo@example.com"
git -C "$SPEC_WORK" config user.name "Online Shop Demo"
mkdir -p "$SPEC_WORK/openspec/changes/add-correlation-id/specs/tracing"
mkdir -p "$SPEC_WORK/openspec/specs/tracing"
cat >"$SPEC_WORK/openspec/config.yaml" <<'EOF'
schema: spec-driven
EOF
cat >"$SPEC_WORK/openspec/specs/tracing/spec.md" <<'EOF'
# Cross-Service Request Tracing

## Requirements

### Requirement: Services carry a correlation id
<!-- id: REQ-SHOP-CORR-BASE-001 -->
Every service in the shop system MUST carry a correlation id so a single
order can be traced across the catalog, order, and notification services.

#### Scenario: Correlation id is present
- **WHEN** an order flows through the system
- **THEN** the correlation id can be read from each service involved
EOF
cat >"$SPEC_WORK/openspec/changes/add-correlation-id/proposal.md" <<'EOF'
# Add a shared correlation id across the shop services

## Why

Support asked how to trace one customer's order across three independent
repositories once something goes wrong -- today nothing ties a catalog
lookup, an order, and its notification together.
EOF
cat >"$SPEC_WORK/openspec/changes/add-correlation-id/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Add a correlation_id field to the service
EOF
cat >"$SPEC_WORK/openspec/changes/add-correlation-id/scope.yaml" <<EOF
repositories:
  - repo_id: $REPO_1_ID
  - repo_id: $REPO_2_ID
  - repo_id: $REPO_3_ID
EOF
cat >"$SPEC_WORK/openspec/changes/add-correlation-id/specs/tracing/spec.md" <<'EOF'
## ADDED Requirements

### Requirement: Every service exposes a correlation_id field
<!-- id: REQ-SHOP-CORR-001 -->
Every one of the three shop services MUST carry a `correlation_id` field
alongside its own core data, so a request can be traced end to end.

#### Scenario: Three services are coordinated
- **WHEN** the change is prepared
- **THEN** all three repositories carry a correlation_id field
EOF
git -C "$SPEC_WORK" add .
git -C "$SPEC_WORK" commit -q -m "spec: add a shared correlation id across the shop services"
SPEC_SHA="$(git -C "$SPEC_WORK" rev-parse HEAD)"
SPEC_URL="$BASE/$ORG_PATH/shop-spec-$SUFFIX.git"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
pass "OpenSpec change pushed to the real SPEC repository ($SPEC_SHA)"

CHANGE_JSON="$ARTIFACT_DIR/base-change-projected.json"
i=0
while [ "$i" -lt 120 ]; do
  status="$(curl -sS -o "$CHANGE_JSON" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/add-correlation-id" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.repository_changes | length == 3' "$CHANGE_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 120 ] || fail "the change did not project across three repositories: $(cat "$CHANGE_JSON")"
SPEC_CHANGE_ID="$(jq -r '.repository_changes[0].spec_change_id' "$CHANGE_JSON")"
pass "one OpenSpec change projected across exactly three repositories"

SNAPSHOT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/add-correlation-id/snapshot" '{}' "$ARTIFACT_DIR/base-snapshot.json")"
[ "$SNAPSHOT_STATUS" = 200 ] || fail "snapshot action -> $SNAPSHOT_STATUS: $(cat "$ARTIFACT_DIR/base-snapshot.json")"
jq -e 'length == 4 and all(.base_sha | length == 40)' "$ARTIFACT_DIR/base-snapshot.json" >/dev/null || fail "snapshot does not contain SPEC plus three real SHA baselines"
pass "immutable baseline snapshot captured for SPEC plus all three shop services"

# ---------------------------------------------------------------------------
# Coordinator PAT: creates the workspace, adopts tasks, opens the change set.
# ---------------------------------------------------------------------------

COORD_TOOLS='["create_workspace","get_workspace","get_workspace_status","get_workspace_context","open_change_set","adopt_spec_change","list_open_tasks","list_change_tasks","list_agent_activity","get_requirement","list_capabilities"]'
COORD_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --argjson tools "$COORD_TOOLS" '{name:"shop-demo-coordinator",kind:"agent",tool_allowlist:$tools}')")" || fail "could not mint the coordinator PAT"
COORD_TOKEN="$(echo "$COORD_RESPONSE" | jq -r '.token')"
COORD_ID="$(echo "$COORD_RESPONSE" | jq -r '.id')"
echo "$COORD_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/coordinator-grant.json"

mcp_init() {
  token="$1"; name="$2"
  headers="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
    -H "Authorization: Bearer $token" \
    -d "$(jq -n --arg name "$name" '{jsonrpc:"2.0",id:1,method:"initialize",params:{protocolVersion:"2025-06-18",capabilities:{},clientInfo:{name:$name,version:"1"}}}')")" || fail "MCP initialize failed for $name"
  echo "$headers" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}'
}
# Retries on the gateway's own MCP-level rate limit (several agents
# genuinely working in parallel are expected to occasionally hit it), same
# reasoning as demo/scenario_cross_repo_change_set.sh's own identical helper.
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

COORD_SESSION="$(mcp_init "$COORD_TOKEN" "shop-demo-coordinator")"
[ -n "$COORD_SESSION" ] || fail "coordinator MCP session was not returned"

WORKSPACE_ARGS="$(jq -n --arg system "$SYSTEM_ID" --arg key "shop-base-$SUFFIX" '{system_id:$system,slug:"add-correlation-id",workspace_key:$key,branch_prefix:"agent/shop"}')"
WORKSPACE="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" create_workspace "$WORKSPACE_ARGS")" || fail "create_workspace transport failed"
echo "$WORKSPACE" >"$ARTIFACT_DIR/mcp-create-workspace.json"
WORKSPACE_ID="$(echo "$WORKSPACE" | jq -r '.workspace_id')"
echo "$WORKSPACE" | jq -e '.status == "READY" and (.repositories | length == 3)' >/dev/null || fail "coordinated workspace did not become READY: $WORKSPACE"
pass "coordinated workspace created with one real branch in each of the three shop services ($WORKSPACE_ID)"

for repo_id in $REPO_IDS; do
  api_post "/systems/$SYSTEM_ID/spec/changes/add-correlation-id/repositories/$repo_id/adopt" '{}' "$WORKDIR/adopt-$repo_id.json" >/dev/null
done
pass "each repository's task queue adopted the change"

# ---------------------------------------------------------------------------
# Three agents, one per service, work in parallel through independent MCP
# sessions -- catalog, order, and notification each get their own real
# commit adding the correlation_id field, in their own real branch, at the
# same time.
# ---------------------------------------------------------------------------

RUN_TOOLS='["create_agent_run","transition_agent_run","claim_task","complete_task","commit_workspace_changes","get_workspace_context","list_open_tasks"]'
RC_IDS=""
SERVICE_1="catalog"; SERVICE_2="order"; SERVICE_3="notification"
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  rc_id="$(jq -r --arg repo "$repo" '.repository_changes[] | select(.repo_id == $repo) | .id' "$CHANGE_JSON")"
  eval "RC_${n}=$rc_id"
  eval "service=\$SERVICE_${n}"
  pat_response="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --arg repo "$repo" --arg name "shop-demo-agent-$service" --argjson tools "$RUN_TOOLS" '{name:$name,kind:"agent",repo_ids:[$repo],path_globs:["**"],tool_allowlist:$tools}')")" || fail "could not mint PAT for the $service agent"
  eval "PAT_${n}_ID=$(echo "$pat_response" | jq -r '.id')"
  eval "PAT_${n}_TOKEN=$(echo "$pat_response" | jq -r '.token')"
  echo "$pat_response" | jq 'del(.token)' >"$ARTIFACT_DIR/agent-$service-grant.json"
done
pass "three independently scoped agent grants minted, one per shop service"

WORKSPACE_CONTEXT="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" get_workspace_context "$(jq -n --arg workspace "$WORKSPACE_ID" '{workspace_id:$workspace}')")" || fail "coordinator get_workspace_context transport failed"
echo "$WORKSPACE_CONTEXT" >"$ARTIFACT_DIR/coordinator-get_workspace_context.json"

run_agent() {
  n="$1"; eval "repo=\$REPO_${n}_ID"; eval "rc=\$RC_${n}"; eval "token=\$PAT_${n}_TOKEN"; eval "service=\$SERVICE_${n}"
  label="agent-$service"
  session="$(mcp_init "$token" "$label")" || return 1
  echo "$session" >"$ARTIFACT_DIR/$label-mcp-session.txt"

  open_tasks="$(mcp_call_as "$token" "$session" list_open_tasks "$(jq -n --arg repo "$repo" '{repo_id:$repo}')")" || return 1
  echo "$open_tasks" >"$ARTIFACT_DIR/$label-01-list_open_tasks.json"
  task_id="$(echo "$open_tasks" | jq -r --arg rc "$rc" '.tasks[] | select(.repository_change_id == $rc) | .id' | head -1)"
  [ -n "$task_id" ] && [ "$task_id" != null ] || return 1

  start_ms="$(date +%s%3N)"
  run="$(mcp_call_as "$token" "$session" create_agent_run "$(jq -n --arg repo "$repo" --arg system "$SYSTEM_ID" --arg change "$SPEC_CHANGE_ID" --arg rc "$rc" --arg task "$task_id" --arg model "claude-sonnet-5-$service" \
    '{repo_id:$repo,system_id:$system,spec_change_id:$change,repository_change_id:$rc,agent_task_id:$task,harness:"claude-code",provider:"anthropic",model_id:$model}')")" || return 1
  echo "$run" | jq 'del(.grant_token)' >"$ARTIFACT_DIR/$label-02-create_agent_run.json"
  run_id="$(echo "$run" | jq -r '.id')"
  [ -n "$run_id" ] && [ "$run_id" != null ] || return 1

  transition="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"running",summary:"started adding correlation_id"}')")" || return 1
  echo "$transition" >"$ARTIFACT_DIR/$label-03-transition_running.json"

  claim="$(mcp_call_as "$token" "$session" claim_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')")" || return 1
  echo "$claim" >"$ARTIFACT_DIR/$label-04-claim_task.json"

  branch="$(echo "$WORKSPACE_CONTEXT" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .branch_name')"
  expected="$(echo "$WORKSPACE_CONTEXT" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .current_sha')"
  [ -n "$branch" ] && [ "$branch" != null ] && [ -n "$expected" ] || return 1

  commit="$(mcp_call_as "$token" "$session" commit_workspace_changes "$(jq -n --arg repo "$repo" --arg workspace "$WORKSPACE_ID" --arg run "$run_id" --arg expected "$expected" --arg model "claude-sonnet-5-$service" \
    '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/correlation.py",content:("\"\"\"Correlation id support (REQ-SHOP-CORR-001).\n\nEvery service carries a correlation_id so a single order can be traced\nacross the catalog, order, and notification services.\n\"\"\"\nimport uuid\n\n\ndef new_correlation_id():\n    return str(uuid.uuid4().hex)\n")}],message:"feat: add correlation_id (REQ-SHOP-CORR-001)",author_name:$model,author_email:($model+"@demo.example"),model_id:$model,prompt_hash:("shop-demo-prompt-"+$model)}')")" || return 1
  echo "$commit" >"$ARTIFACT_DIR/$label-06-commit_workspace_changes.json"
  commit_sha="$(echo "$commit" | jq -r '.commit')"
  [ -n "$commit_sha" ] && [ "$commit_sha" != null ] || return 1

  complete="$(mcp_call_as "$token" "$session" complete_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')")" || return 1
  echo "$complete" >"$ARTIFACT_DIR/$label-07-complete_task.json"

  finished="$(mcp_call_as "$token" "$session" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"completed",summary:"committed the correlation_id field",outcome:"completed"}')")" || return 1
  echo "$finished" >"$ARTIFACT_DIR/$label-08-transition_completed.json"
  end_ms="$(date +%s%3N)"

  jq -n --arg n "$n" --arg service "$service" --arg repo "$repo" --arg rc "$rc" --arg task "$task_id" --arg run "$run_id" --arg branch "$branch" --arg commit "$commit_sha" --arg start "$start_ms" --arg end "$end_ms" \
    '{agent:$n,service:$service,repo_id:$repo,repository_change_id:$rc,agent_task_id:$task,agent_run_id:$run,branch:$branch,commit:$commit,start_ms:($start|tonumber),end_ms:($end|tonumber)}' >"$ARTIFACT_DIR/agent-$service-window.json"
}

run_agent 1 & PID1=$!
run_agent 2 & PID2=$!
run_agent 3 & PID3=$!
FAILED_AGENTS=0
wait "$PID1" || FAILED_AGENTS=$((FAILED_AGENTS + 1))
wait "$PID2" || FAILED_AGENTS=$((FAILED_AGENTS + 1))
wait "$PID3" || FAILED_AGENTS=$((FAILED_AGENTS + 1))
[ "$FAILED_AGENTS" -eq 0 ] || fail "$FAILED_AGENTS of 3 parallel agent workflows failed"
pass "catalog, order, and notification each completed their own task through independent MCP sessions"

S1="$(jq -r '.start_ms' "$ARTIFACT_DIR/agent-$SERVICE_1-window.json")"; E1="$(jq -r '.end_ms' "$ARTIFACT_DIR/agent-$SERVICE_1-window.json")"
S2="$(jq -r '.start_ms' "$ARTIFACT_DIR/agent-$SERVICE_2-window.json")"; E2="$(jq -r '.end_ms' "$ARTIFACT_DIR/agent-$SERVICE_2-window.json")"
S3="$(jq -r '.start_ms' "$ARTIFACT_DIR/agent-$SERVICE_3-window.json")"; E3="$(jq -r '.end_ms' "$ARTIFACT_DIR/agent-$SERVICE_3-window.json")"
[ "$S1" -lt "$E2" ] && [ "$S2" -lt "$E1" ] && [ "$S2" -lt "$E3" ] && [ "$S3" -lt "$E2" ] || fail "the three agent run windows did not overlap -- this would not prove parallel work"
pass "the three agent run windows genuinely overlap in wall-clock time"

# One coordinated call opens all three merge requests as a single named set.
OPEN_SET="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" open_change_set "$(jq -n --arg workspace "$WORKSPACE_ID" '{workspace_id:$workspace,title:"Add a shared correlation id across the shop services",description:"Adds correlation_id to catalog, order, and notification (REQ-SHOP-CORR-001).",is_draft:false}')")" || fail "open_change_set transport failed"
echo "$OPEN_SET" >"$ARTIFACT_DIR/09-open_change_set.json"
echo "$OPEN_SET" | jq -e '.status == "READY" and (.repositories | length == 3) and all(.repositories[]; .merge_request_id != null and .mr_status == "OPENED")' >/dev/null \
  || fail "open_change_set did not open a real merge request in every repository: $OPEN_SET"
pass "one coordinated call opened exactly three real merge requests, one per shop service"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  mr_id="$(echo "$OPEN_SET" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .merge_request_id')"
  eval "BASE_MR_${n}=$mr_id"
done

REST_CHANGE="$ARTIFACT_DIR/10-rest-change-with-workspaces.json"
api_get "/systems/$SYSTEM_ID/spec/changes/add-correlation-id" "$REST_CHANGE" >/dev/null
jq -e --arg ws "$WORKSPACE_ID" '.workspaces[] | select(.id == $ws) | .readiness == "READY"' "$REST_CHANGE" >/dev/null || fail "REST readiness does not report READY after opening: $(cat "$REST_CHANGE")"
pass "REST read of the change reports the set as READY, computed from the real merge requests"

curl -sf -X DELETE "$BASE/pats/$PAT_1_ID" -H "$AUTH" >/dev/null
curl -sf -X DELETE "$BASE/pats/$PAT_2_ID" -H "$AUTH" >/dev/null
curl -sf -X DELETE "$BASE/pats/$PAT_3_ID" -H "$AUTH" >/dev/null
pass "the three per-service agent grants are revoked once their runs finished"

echo
echo "== base change-set complete: $PASS checks passed so far =="

# ---------------------------------------------------------------------------
# A second, dependent change set is stacked on the first: validating the
# correlation id's format, continuing before the base set has even landed.
# Opening it derives each service's target branch from the base set's own
# merge request (never a client-supplied target); merging the base set
# then telescopes every dependent merge request onto the real trunk, one
# hop per repository.
# ---------------------------------------------------------------------------

echo
echo "== a dependent change set is stacked on the base set =="

SPEC_WORK2="$WORKDIR/spec-work-2"
GIT_SSL_NO_VERIFY=true git clone -q -c "http.extraHeader=$AUTH" "$SPEC_URL" "$SPEC_WORK2"
git -C "$SPEC_WORK2" config user.email "demo@example.com"
git -C "$SPEC_WORK2" config user.name "Online Shop Demo"
mkdir -p "$SPEC_WORK2/openspec/changes/validate-correlation-id-format/specs/tracing"
cat >"$SPEC_WORK2/openspec/changes/validate-correlation-id-format/proposal.md" <<'EOF'
# Validate the correlation id format

## Why

Continues `add-correlation-id` before it has landed everywhere: a free-form
correlation id is hard to search for in logs -- it should be a real UUID.
EOF
cat >"$SPEC_WORK2/openspec/changes/validate-correlation-id-format/tasks.md" <<'EOF'
## Implementation

- [ ] 1.1 Document the UUID v4 requirement in each service
EOF
cat >"$SPEC_WORK2/openspec/changes/validate-correlation-id-format/scope.yaml" <<EOF
repositories:
  - repo_id: $REPO_1_ID
  - repo_id: $REPO_2_ID
  - repo_id: $REPO_3_ID
EOF
cat >"$SPEC_WORK2/openspec/changes/validate-correlation-id-format/specs/tracing/spec.md" <<'EOF'
## MODIFIED Requirements

### Requirement: Every service exposes a correlation_id field
<!-- id: REQ-SHOP-CORR-001 -->
Every one of the three shop services MUST carry a `correlation_id` field,
and that field MUST be a valid UUID v4 once this change lands.

#### Scenario: Three services are coordinated
- **WHEN** the change is prepared
- **THEN** all three repositories carry a correlation_id field
EOF
git -C "$SPEC_WORK2" add .
git -C "$SPEC_WORK2" commit -q -m "spec: validate the correlation id format"
SPEC_SHA2="$(git -C "$SPEC_WORK2" rev-parse HEAD)"
GIT_SSL_NO_VERIFY=true git -C "$SPEC_WORK2" -c "http.extraHeader=$AUTH" push -q "$SPEC_URL" main
pass "dependent OpenSpec change pushed to the same SPEC repository ($SPEC_SHA2)"

DEP_CHANGE_JSON="$ARTIFACT_DIR/dependent-change-projected.json"
i=0
while [ "$i" -lt 120 ]; do
  status="$(curl -sS -o "$DEP_CHANGE_JSON" -w '%{http_code}' "$BASE/systems/$SYSTEM_ID/spec/changes/validate-correlation-id-format" -H "$AUTH" 2>/dev/null || true)"
  if [ "$status" = 200 ] && jq -e '.repository_changes | length == 3' "$DEP_CHANGE_JSON" >/dev/null 2>&1; then break; fi
  i=$((i + 1)); sleep 1
done
[ "$i" -lt 120 ] || fail "the dependent change did not project across three repositories: $(cat "$DEP_CHANGE_JSON")"
pass "the dependent change projected across the same three repositories"

DEP_SNAPSHOT_STATUS="$(api_post "/systems/$SYSTEM_ID/spec/changes/validate-correlation-id-format/snapshot" '{}' "$ARTIFACT_DIR/dependent-snapshot.json")"
[ "$DEP_SNAPSHOT_STATUS" = 200 ] || fail "dependent snapshot -> $DEP_SNAPSHOT_STATUS: $(cat "$ARTIFACT_DIR/dependent-snapshot.json")"
for repo_id in $REPO_IDS; do
  api_post "/systems/$SYSTEM_ID/spec/changes/validate-correlation-id-format/repositories/$repo_id/adopt" '{}' "$WORKDIR/dep-adopt-$repo_id.json" >/dev/null
done
pass "dependent change snapshotted and adopted into all three repository queues"

DEP_WORKSPACE_ARGS="$(jq -n --arg system "$SYSTEM_ID" --arg key "shop-dep-$SUFFIX" '{system_id:$system,slug:"validate-correlation-id-format",workspace_key:$key,branch_prefix:"agent/shop-dep"}')"
DEP_WORKSPACE="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" create_workspace "$DEP_WORKSPACE_ARGS")" || fail "dependent create_workspace transport failed"
echo "$DEP_WORKSPACE" >"$ARTIFACT_DIR/dependent-mcp-create-workspace.json"
DEP_WORKSPACE_ID="$(echo "$DEP_WORKSPACE" | jq -r '.workspace_id')"
echo "$DEP_WORKSPACE" | jq -e '.status == "READY" and (.repositories | length == 3)' >/dev/null || fail "dependent workspace did not become READY: $DEP_WORKSPACE"
pass "dependent coordinated workspace created ($DEP_WORKSPACE_ID)"

# One implementation pass across all three dependent branches -- the
# stacking mechanism is the point here, not parallelism (already proven
# above), so this runs as one scoped agent rather than three.
DEP_TOOLS='["create_agent_run","transition_agent_run","claim_task","complete_task","commit_workspace_changes","list_open_tasks"]'
DEP_PAT_RESPONSE="$(curl -sf -X POST "$BASE/pats" -H "$AUTH" -H 'Content-Type: application/json' -d "$(jq -n --argjson repos "$(printf '%s\n' $REPO_IDS | jq -R . | jq -s .)" --argjson tools "$DEP_TOOLS" '{name:"shop-demo-dependent-agent",kind:"agent",repo_ids:$repos,path_globs:["**"],tool_allowlist:$tools}')")" || fail "could not mint the dependent agent PAT"
DEP_PAT_ID="$(echo "$DEP_PAT_RESPONSE" | jq -r '.id')"
DEP_PAT_TOKEN="$(echo "$DEP_PAT_RESPONSE" | jq -r '.token')"
echo "$DEP_PAT_RESPONSE" | jq 'del(.token)' >"$ARTIFACT_DIR/dependent-agent-grant.json"
DEP_SESSION="$(mcp_init "$DEP_PAT_TOKEN" "shop-demo-dependent-agent")" || fail "dependent agent MCP session failed"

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
  # The dependent branch is created fresh off main (create_workspace has no
  # git-level "stack on this other branch" option -- only open_change_set's
  # own MR target_branch is stacked), so it never contains the base branch's
  # own commit as an ancestor. Found live running this exact script: even
  # appending non-overlapping *text* to a copy of the base's real content
  # still conflicts for real, because the base commit rewrites the seed
  # file's docstring wholesale -- git's line-based 3-way merge sees both
  # diffs from the seed as replacing the identical original lines and
  # cannot tell that the dependent's version is a superset, regardless of
  # byte-for-byte agreement on the shared prefix. There is no reliable way
  # to make one commit's diff provably "non-overlapping" with another's
  # when both replace the same file's early lines from a common ancestor
  # that neither side's real content matches exactly.
  #
  # The robust fix: the dependent change adds a genuinely new, disjoint
  # path (src/correlation_validation.py) instead of re-touching
  # src/correlation.py at all. Real dependency between the two changes is
  # still true and visible (this file's own docstring names the base
  # requirement, and get_requirement/provenance still trace both to
  # REQ-SHOP-CORR-001) -- it just does not require the platform to do
  # git-level branch stacking it does not implement, so telescoping the MR
  # onto the real trunk after the base merges has nothing left to
  # conflict over.
  new_content='"""Validates the correlation_id REQ-SHOP-CORR-001 requires (see correlation.py).

A separate module, not an edit to correlation.py itself: this change set
is stacked on add-correlation-id and opened before that base change
merges, so this branch cannot yet see the base branch'"'"'s own commit to
that file as an ancestor.
"""
import uuid


def is_valid_correlation_id(value):
    """REQ-SHOP-CORR-001: the value MUST be a valid UUID v4."""
    try:
        return str(uuid.UUID(value, version=4)) == value.lower()
    except ValueError:
        return False
'
  commit="$(mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" commit_workspace_changes "$(jq -n --arg repo "$repo" --arg workspace "$DEP_WORKSPACE_ID" --arg run "$run_id" --arg expected "$expected" --arg content "$new_content" \
    '{repo_id:$repo,workspace_id:$workspace,agent_run_id:$run,expected_old_sha:$expected,files:[{path:"src/correlation_validation.py",content:$content}],message:"feat: validate correlation_id as a real UUID v4",author_name:"claude-sonnet-5-dependent",author_email:"claude-sonnet-5-dependent@demo.example",model_id:"claude-sonnet-5-dependent",prompt_hash:"shop-demo-dependent-prompt"}')")" || fail "dependent commit failed for repo $n"
  echo "$commit" >"$ARTIFACT_DIR/dependent-repo-$n-commit.json"
  echo "$commit" | jq -e '.commit != null' >/dev/null || fail "dependent commit for repo $n did not land: $commit"
  mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" complete_task "$(jq -n --arg repo "$repo" --arg task "$task_id" '{repo_id:$repo,task_id:$task}')" >/dev/null
  mcp_call_as "$DEP_PAT_TOKEN" "$DEP_SESSION" transition_agent_run "$(jq -n --arg repo "$repo" --arg run "$run_id" '{repo_id:$repo,run_id:$run,status:"completed",outcome:"completed"}')" >/dev/null
done
curl -sf -X DELETE "$BASE/pats/$DEP_PAT_ID" -H "$AUTH" >/dev/null
pass "one real commit continuing the correlation-id change lands on each of the three dependent branches"

# The core stacking proof: opening the dependent set derives every target
# branch from the base set's own merge requests, ignoring anything else.
STACK_OPEN="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" open_change_set "$(jq -n --arg workspace "$DEP_WORKSPACE_ID" --arg base "$WORKSPACE_ID" \
  '{workspace_id:$workspace,stacked_on_workspace_id:$base,title:"Validate the correlation id format",description:"Stacked on add-correlation-id (REQ-SHOP-CORR-001).",is_draft:false}')")" || fail "stacked open_change_set transport failed"
echo "$STACK_OPEN" >"$ARTIFACT_DIR/open_change_set_stacked.json"
echo "$STACK_OPEN" | jq -e '.status == "READY" and (.repositories | length == 3) and all(.repositories[]; .merge_request_id != null and .mr_status == "OPENED")' >/dev/null \
  || fail "stacked open_change_set did not open a real merge request in every repository: $STACK_OPEN"
pass "one coordinated call opened three merge requests stacked on the base set"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "base_mr=\$BASE_MR_${n}"
  dep_mr="$(echo "$STACK_OPEN" | jq -r --arg repo "$repo" '.repositories[] | select(.repo_id == $repo) | .merge_request_id')"
  eval "DEP_MR_${n}=$dep_mr"
  detail="$ARTIFACT_DIR/repo-$n-dependent-mr-before-merge.json"
  api_get "/repos/$repo/merge-requests/$dep_mr" "$detail" >/dev/null
  base_source_branch="$(curl -sS "$BASE/repos/$repo/merge-requests/$base_mr" -H "$AUTH" | jq -r '.source_branch')"
  jq -e --arg base "$base_mr" --arg target "$base_source_branch" '.stacked_on.id == $base and .target_branch == $target' "$detail" >/dev/null \
    || fail "repo $n: dependent MR's target was not derived from the base MR's own source branch: $(cat "$detail")"
done
pass "each dependent merge request's target branch was derived from its base merge request, not client-supplied"

# Merge the base set as one coordinated operation, then confirm every
# dependent merge request telescoped onto the real trunk on its own.
MERGE_BASE="$ARTIFACT_DIR/merge-base-set.json"
merge_status="$(curl -sS -o "$MERGE_BASE" -w '%{http_code}' -X POST "$BASE/systems/$SYSTEM_ID/spec/changes/add-correlation-id/workspaces/$WORKSPACE_ID/merge" -H "$AUTH" -H 'Content-Type: application/json' -d '{}')"
[ "$merge_status" = 200 ] || fail "merging the base change set -> $merge_status: $(cat "$MERGE_BASE")"
jq -e '.readiness == "MERGED" and (.merged | length == 3) and .failed == null' "$MERGE_BASE" >/dev/null || fail "the base set did not report fully merged: $(cat "$MERGE_BASE")"
pass "the base change set merged as one coordinated operation across catalog, order, and notification"

for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "dep_mr=\$DEP_MR_${n}"
  detail="$ARTIFACT_DIR/repo-$n-dependent-mr-after-merge.json"
  i=0
  while [ "$i" -lt 30 ]; do
    api_get "/repos/$repo/merge-requests/$dep_mr" "$detail" >/dev/null
    [ "$(jq -r '.target_branch' "$detail")" = "main" ] && break
    i=$((i + 1)); sleep 1
  done
  jq -e '.target_branch == "main" and .status == "open" and .stacked_on.status == "merged"' "$detail" >/dev/null \
    || fail "repo $n: the dependent merge request did not telescope onto the real trunk after its base merged: $(cat "$detail")"
done
pass "every dependent merge request telescoped onto the real trunk, one hop per service, without being merged itself"

DEP_CHANGE_AFTER="$ARTIFACT_DIR/dependent-change-readiness-after-base-merge.json"
api_get "/systems/$SYSTEM_ID/spec/changes/validate-correlation-id-format" "$DEP_CHANGE_AFTER" >/dev/null
jq -e --arg ws "$DEP_WORKSPACE_ID" '.workspaces[] | select(.id == $ws) | .readiness == "READY"' "$DEP_CHANGE_AFTER" >/dev/null \
  || fail "the dependent set's own readiness did not read READY against the real trunk after retargeting: $(cat "$DEP_CHANGE_AFTER")"
pass "the dependent set now reads READY against the real trunk -- it can be merged next without any manual retargeting"

echo
echo "== dependent change-set complete: $PASS checks passed in total =="

# ---------------------------------------------------------------------------
# Provenance: for every commit and merge request produced above, show which
# requirement, which OpenSpec change and which Agent Run produced it -- read
# back from the platform's own agent-activity record, not asserted from
# this script's own bookkeeping.
# ---------------------------------------------------------------------------

echo
echo "== provenance: requirement -> change -> run -> commit -> MR =="

REQUIREMENT="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" get_requirement "$(jq -n --arg repo "$REPO_1_ID" '{repo_id:$repo,requirement_key:"REQ-SHOP-CORR-BASE-001"}')")" || fail "get_requirement transport failed"
echo "$REQUIREMENT" >"$ARTIFACT_DIR/requirement.json"
echo "$REQUIREMENT" | jq -e '.requirement.id == "REQ-SHOP-CORR-BASE-001"' >/dev/null || fail "requirement did not resolve through the implementation repository: $REQUIREMENT"
pass "the requirement behind both changes resolves from an implementation repository, by stable id"

PROVENANCE_ENTRIES="$WORKDIR/provenance-entries.json"
echo "[]" >"$PROVENANCE_ENTRIES"
for n in 1 2 3; do
  eval "repo=\$REPO_${n}_ID"
  eval "service=\$SERVICE_${n}"
  window="$ARTIFACT_DIR/agent-$service-window.json"
  run_id="$(jq -r '.agent_run_id' "$window")"
  commit_sha="$(jq -r '.commit' "$window")"
  rc_id="$(jq -r '.repository_change_id' "$window")"
  task_id="$(jq -r '.agent_task_id' "$window")"
  eval "base_mr=\$BASE_MR_${n}"

  activity="$(mcp_call_as "$COORD_TOKEN" "$COORD_SESSION" list_agent_activity "$(jq -n --arg repo "$repo" '{repo_id:$repo,limit:50}')")" || fail "list_agent_activity failed for repo $n"
  echo "$activity" >"$ARTIFACT_DIR/repo-$n-agent-activity.json"
  echo "$activity" | jq -e --arg run "$run_id" --arg commit "$commit_sha" \
    'any(.entries[]; .action == "commit_workspace_changes" and .agent_run_id == $run and .commit_sha == $commit)' >/dev/null \
    || fail "repo $n: the platform's own Agent Activity record does not attribute this commit to the real agent run: $activity"
  echo "$activity" | jq -e --arg mr "$base_mr" \
    'any(.entries[]; .action == "open_change_set" and .merge_request_id == $mr)' >/dev/null \
    || fail "repo $n: the platform's own Agent Activity record does not attribute the merge request to the coordinated open: $activity"

  run_detail="$ARTIFACT_DIR/repo-$n-agent-run.json"
  api_get "/repos/$repo/agent-runs/$run_id" "$run_detail" >/dev/null
  jq -e '.status == "completed"' "$run_detail" >/dev/null || fail "repo $n: REST agent-run read does not show a completed run"

  entry="$(jq -n --arg service "$service" --arg repo "$repo" --arg rc "$rc_id" --arg task "$task_id" --arg run "$run_id" \
    --argjson model "$(jq -c '.model_id' "$run_detail")" --argjson harness "$(jq -c '.harness' "$run_detail")" \
    --arg commit "$commit_sha" --arg mr "$base_mr" \
    '{requirement:"REQ-SHOP-CORR-BASE-001",spec_change:"add-correlation-id",service:$service,repo_id:$repo,repository_change_id:$rc,agent_task_id:$task,agent_run_id:$run,model_id:$model,harness:$harness,commit:$commit,merge_request_id:$mr}')"
  jq --argjson entry "$entry" '. + [$entry]' "$PROVENANCE_ENTRIES" >"$PROVENANCE_ENTRIES.tmp" && mv "$PROVENANCE_ENTRIES.tmp" "$PROVENANCE_ENTRIES"
done
cp "$PROVENANCE_ENTRIES" "$ARTIFACT_DIR/provenance.json"
pass "for each of the three commits and merge requests, the platform's own Agent Activity record confirms which run produced it"

for n in 1 2 3; do
  eval "dep_mr=\$DEP_MR_${n}"
  eval "base_mr=\$BASE_MR_${n}"
  detail="$ARTIFACT_DIR/repo-$n-dependent-mr-after-merge.json"
  jq -e --arg base "$base_mr" '.stacked_on.id == $base' "$detail" >/dev/null || fail "repo $n: the dependent MR's stacked_on link did not survive the base merge"
done
pass "the dependent merge requests still name their real base after it merged -- the stack's provenance is not lost by retargeting"

cat >"$ARTIFACT_DIR/provenance-report.md" <<EOF
# Демонстрация: координация MR между репозиториями (интернет-магазин)

Спецификация: tasks/improve_25-08.md, раздел «Демо» (система интернет-магазина
из трёх независимых сервисов). Технический механизм — тот же, что
openspec/changes/cross-repo-change-set: один координированный вызов открывает
и сливает merge request сразу в нескольких репозиториях как один именованный
набор.

Стенд: $BASE. System: $SYSTEM_ID.

Каждая связь ниже прочитана из Agent Activity самой платформы после
реального прогона — не заявлена этим скриптом, а подтверждена ответом
сервера.

## Три сервиса — три независимых репозитория

| Сервис | Репозиторий | Роль |
| --- | --- | --- |
| Catalog Service | \`$REPO_1_ID\` | каталог товаров |
| Order Service | \`$REPO_2_ID\` | оформление заказов |
| Notification Service | \`$REPO_3_ID\` | уведомления |

## Базовый набор: add-correlation-id

Требование **REQ-SHOP-CORR-BASE-001** (\`tracing/spec.md\`, SPEC-репозиторий
$SPEC_ID): «каждый сервис MUST нести поле \`correlation_id\` для сквозной
трассировки заказа».

| Сервис | Agent Run (модель) | Задача | Коммит | Merge Request |
| --- | --- | --- | --- | --- |
EOF
for n in 1 2 3; do
  eval "service=\$SERVICE_${n}"
  window="$ARTIFACT_DIR/agent-$service-window.json"
  commit="$(jq -r '.commit' "$window" | cut -c1-10)"
  eval "base_mr=\$BASE_MR_${n}"
  echo "| $service | claude-sonnet-5-$service | Implement OpenSpec task 1.1 | \`$commit\` | \`$base_mr\` |" >>"$ARTIFACT_DIR/provenance-report.md"
done
cat >>"$ARTIFACT_DIR/provenance-report.md" <<EOF

Три прогона выполнялись тремя независимыми MCP-сессиями с раздельными,
отзываемыми грантами, перекрывающимися по времени (см. \`agent-*-window.json\`)
— это реальный параллелизм, а не последовательность, выданная за него.
Один координирующий вызов \`open_change_set\` открыл все три merge request
как один именованный набор.

## Зависимый набор: validate-correlation-id-format

Стек поверх базового: целевая ветка каждого зависимого merge request выведена
из исходной ветки соответствующего базового merge request, а не задана
клиентом. После слияния базового набора одним координированным вызовом
(\`POST .../workspaces/$WORKSPACE_ID/merge\`) каждый зависимый merge request
телескопически перешёл на реальный ствол — по одному шагу в каждом
репозитории, без слияния самого зависимого запроса.

| Сервис | Зависимый MR | Базовый MR (после слияния) | Цель после перенацеливания |
| --- | --- | --- | --- |
EOF
for n in 1 2 3; do
  eval "service=\$SERVICE_${n}"
  eval "dep_mr=\$DEP_MR_${n}"
  eval "base_mr=\$BASE_MR_${n}"
  echo "| $service | \`$dep_mr\` | \`$base_mr\` (merged) | main |" >>"$ARTIFACT_DIR/provenance-report.md"
done
pass "provenance report written for stakeholders"

echo
echo "== provenance complete: $PASS checks passed in total =="
echo "System: $SYSTEM_ID"
echo "Evidence: $ARTIFACT_DIR"
echo "Provenance report: $ARTIFACT_DIR/provenance-report.md"
