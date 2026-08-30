#!/bin/sh
# Phase 7 live check: the Agent Gateway (7A-7F), driven entirely over the
# real MCP protocol (JSON-RPC over Streamable HTTP, `POST /mcp`) against
# the real running platform server -- the same "does the whole system
# actually work, checked live" bar every other demo/scenario_*.sh already
# holds itself to, but this project's own only capability with *no*
# scenario script and *no* web UI surface before this one (found live,
# 2026-08-16, by the user directly: "я вижу что ты что-то сделал с
# реальным ci/cd, но не видел сценария, проверки и этого нет в UI").
#
# Exercises, in order: list_repositories, get_repo_tree/get_file_content,
# search_commits (P3-5 keyword), propose_file_change -> open_merge_request
# (7A's write path), explain_commit/record_decision (7D), index_repository
# + find_code_references (7B, real rust-analyzer), semantic_search_commits
# and semantic_search_files (7C, real pgvector nearest-neighbor), list_agent_activity (7E), and --
# the piece the user specifically flagged, the actual CI/CD-shaped one --
# validate_proposed_change (7F): a real, isolated Kubernetes Job that
# clones the exact proposed commit and runs a real command in it.
#
# 7F needs a real reachable Kubernetes cluster (`k8s/dev-stack/`, or any
# cluster `kubectl` is configured against) and APP_GIT_CLONE_BASE_URL
# pointed at an address that cluster's own pods can reach this server on
# -- optional dev-stack infra, the same category Jenkins/ArgoCD's own
# scenarios already need their own dedicated containers for. If no
# cluster is reachable, this step is reported as a real, visible SKIP
# (not silently folded into PASS) rather than attempted and left to fail
# confusingly.
#
# Usage: ./demo/scenario_agent_gateway.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"

PASS=0
FAIL=0
SKIP=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }
skip() { SKIP=$((SKIP + 1)); echo "  SKIP: $1"; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

SUFFIX="$(date +%s)$$"

# The MCP session id `initialize` assigns -- every `tools/call` after it
# must carry this back (Streamable HTTP's own session model).
MCP_SESSION=""

# Sends one real MCP `tools/call` and prints the parsed JSON-RPC result's
# own `structuredContent` (or the raw `result`/`error` object if a tool
# call itself failed at the JSON-RPC level) -- the Streamable HTTP
# transport's response body is real `text/event-stream` framing, so this
# pulls the last real `data: {...}` line out and parses that.
mcp_call() {
  tool_name="$1"
  arguments_json="$2"
  body="$(jq -n --arg name "$tool_name" --argjson args "$arguments_json" \
    '{jsonrpc:"2.0", id:2, method:"tools/call", params:{name:$name, arguments:$args}}')"
  response="$(curl -sf -X POST "$BASE/mcp" \
    -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
    -H "mcp-session-id: $MCP_SESSION" -H "Authorization: Bearer $AGENT_PAT" \
    -d "$body")"
  json_line="$(echo "$response" | grep '^data: ' | tail -1 | sed 's/^data: //')"
  if echo "$json_line" | jq -e '.result.structuredContent' >/dev/null 2>&1; then
    echo "$json_line" | jq -c '.result.structuredContent'
  else
    echo "$json_line"
  fi
}

echo "== 0. fetching a real Keycloak-signed JWT + provisioning a real org/repo =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Demo Acme\",\"slug\":\"acme_agentgw_$SUFFIX\"}")"
[ "$ORG_RESP" = "201" ] && ok "POST /orgs -> 201" || { bad "POST /orgs -> $ORG_RESP"; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

REPO_PATH_LEAF="agentgw-demo-$SUFFIX"
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"$REPO_PATH_LEAF\",\"org_id\":\"$ORG_ID\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
ADDRESS="$(echo "$ORG_PATH" | tr '.' '/')/$REPO_PATH_LEAF"

# A real, minimal Rust crate -- 7B (index_repository) needs a real
# `cargo`-shaped project for `rust-analyzer scip` to say anything
# meaningful about.
WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
cat > "$WORK/Cargo.toml" <<'EOF'
[package]
name = "agentgw-demo"
version = "0.0.0"
edition = "2021"
EOF
mkdir -p "$WORK/src"
cat > "$WORK/src/lib.rs" <<'EOF'
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}
EOF
echo "# agentgw demo fixture" > "$WORK/README.md"
git -C "$WORK" add Cargo.toml src/lib.rs README.md
git -C "$WORK" commit -q -m "feat: seed fixture crate for the agent gateway demo"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
ok "seeded a real Rust fixture crate over real Smart HTTP"

echo "== 1. minting a real, self-service agent-facing PAT (POST /pats) =="
PAT_RESP="$(curl -sf -X POST "$BASE/pats" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"agent-gateway-demo"}')"
AGENT_PAT="$(echo "$PAT_RESP" | jq -r '.token')"
[ -n "$AGENT_PAT" ] && [ "$AGENT_PAT" != "null" ] && ok "PAT minted" || { bad "PAT mint: $PAT_RESP"; exit 1; }

echo "== 2. a real MCP initialize handshake (/mcp, Streamable HTTP) =="
INIT_HEADERS="$(curl -sf -D - -o /dev/null -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"demo-scenario","version":"0"}}}')"
MCP_SESSION="$(echo "$INIT_HEADERS" | grep -i '^mcp-session-id:' | tr -d '\r' | awk '{print $2}')"
[ -n "$MCP_SESSION" ] && ok "MCP session established: $MCP_SESSION" || { bad "no mcp-session-id in the initialize response"; exit 1; }

echo "== 3. 7A -- list_repositories, get_repo_tree, get_file_content (ACL-filtered reads) =="
LIST="$(mcp_call list_repositories '{}')"
echo "$LIST" | jq -e --arg id "$REPO_ID" '.repositories[] | select(.id == $id)' >/dev/null \
  && ok "list_repositories sees the real repo, ACL-filtered" || bad "repo not found in list_repositories: $LIST"

TREE="$(mcp_call get_repo_tree "$(jq -n --arg id "$REPO_ID" '{repo_id:$id, path:""}')")"
echo "$TREE" | jq -e '.entries[] | select(.name == "README.md")' >/dev/null \
  && ok "get_repo_tree sees the real seeded files" || bad "README.md not found in get_repo_tree: $TREE"

CONTENT="$(mcp_call get_file_content "$(jq -n --arg id "$REPO_ID" '{repo_id:$id, path:"README.md"}')")"
echo "$CONTENT" | jq -r '.content' | grep -q "agentgw demo fixture" \
  && ok "get_file_content reads the real, real content" || bad "unexpected content: $CONTENT"

echo "== 4. P3-5 -- search_commits (real tantivy BM25 ranking) =="
SEARCH="$(mcp_call search_commits "$(jq -n --arg id "$REPO_ID" '{q:"fixture", repo_id:$id, limit:5}')")"
echo "$SEARCH" | jq -e '.hits | length >= 1' >/dev/null \
  && ok "search_commits finds the real seeded commit" || bad "no hits from search_commits: $SEARCH"

echo "== 5. 7A write path -- propose_file_change -> open_merge_request =="
BRANCH="agent/demo-$SUFFIX"
PROPOSE="$(mcp_call propose_file_change "$(jq -n --arg id "$REPO_ID" --arg branch "$BRANCH" \
  '{repo_id:$id, new_branch:$branch, base_ref:"main", files:[{path:"NOTES.md", content:"proposed by the agent gateway demo\n"}], message:"agent: propose a new file", author_name:"Demo Agent", author_email:"agent@example.com"}')")"
NEW_SHA="$(echo "$PROPOSE" | jq -r '.commit')"
[ -n "$NEW_SHA" ] && [ "$NEW_SHA" != "null" ] && ok "propose_file_change created a real commit on a real new branch: $NEW_SHA" || { bad "propose_file_change failed: $PROPOSE"; exit 1; }

MR="$(mcp_call open_merge_request "$(jq -n --arg id "$REPO_ID" --arg branch "$BRANCH" \
  '{repo_id:$id, source_branch:$branch, target_branch:"main", title:"Agent gateway demo MR", description:"opened live by demo/scenario_agent_gateway.sh"}')")"
MR_ID="$(echo "$MR" | jq -r '.id')"
IS_DRAFT="$(echo "$MR" | jq -r '.is_draft')"
[ -n "$MR_ID" ] && [ "$MR_ID" != "null" ] && [ "$IS_DRAFT" = "true" ] && ok "open_merge_request opened a real, structurally-unmergeable draft MR: $MR_ID" || bad "open_merge_request failed or wasn't a draft: $MR"

echo "== 6. 7D -- explain_commit / record_decision (the rationale graph) =="
DECISION="$(mcp_call record_decision "$(jq -n --arg id "$REPO_ID" --arg sha "$NEW_SHA" \
  '{repo_id:$id, commit:$sha, title:"Why NOTES.md was added", body:"Demonstrates the rationale graph live for the agent gateway demo."}')")"
DECISION_ID="$(echo "$DECISION" | jq -r '.id')"
[ -n "$DECISION_ID" ] && [ "$DECISION_ID" != "null" ] && ok "record_decision recorded a real decision: $DECISION_ID" || bad "record_decision failed: $DECISION"

EXPLAIN="$(mcp_call explain_commit "$(jq -n --arg id "$REPO_ID" --arg sha "$NEW_SHA" '{repo_id:$id, commit:$sha}')")"
echo "$EXPLAIN" | jq -e --arg id "$DECISION_ID" '.decision_records[] | select(.id == $id)' >/dev/null \
  && ok "explain_commit resolves the real decision record back" || bad "decision record not found in explain_commit: $EXPLAIN"

echo "== 7. 7B -- index_repository + find_code_references (real rust-analyzer) =="
INDEXED="$(mcp_call index_repository "$(jq -n --arg id "$REPO_ID" '{repo_id:$id}')")"
OCCURRENCES="$(echo "$INDEXED" | jq -r '.occurrences_indexed')"
[ -n "$OCCURRENCES" ] && [ "$OCCURRENCES" != "null" ] && [ "$OCCURRENCES" -gt 0 ] 2>/dev/null \
  && ok "index_repository ran real rust-analyzer, indexed $OCCURRENCES real occurrence(s)" || bad "index_repository failed: $INDEXED"

REFS="$(mcp_call find_code_references "$(jq -n --arg id "$REPO_ID" '{repo_id:$id, query:"add", only_definitions:false, limit:10}')")"
echo "$REFS" | jq -e '.occurrences | length >= 1' >/dev/null \
  && ok "find_code_references found the real seeded add() function" || bad "no occurrences from find_code_references: $REFS"

echo "== 8. 7C -- semantic_search_commits (real pgvector nearest-neighbor) =="
# NF-21's own real per-subject rate limit (30-call burst, ~1 token/50s
# refill) is shared across this whole script's one identity -- a
# once-per-second poll here would burn up to 30 more calls on top of
# the ~15 this script already made by this point, real enough to starve
# a later step (found live: step 9 failing with a real "rate limit
# exceeded" after this loop ran its full 30 attempts). 10 attempts,
# 3s apart, keeps the same real ~30s worst-case wait while spending a
# third as much of the shared budget.
FOUND=0
i=0
while [ "$i" -lt 10 ]; do
  SEMANTIC="$(mcp_call semantic_search_commits "$(jq -n --arg id "$REPO_ID" '{repo_id:$id, query:"a starter project with an addition helper", limit:5}')" 2>/dev/null || echo '{}')"
  if echo "$SEMANTIC" | jq -e '.hits | length >= 1' >/dev/null 2>&1; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 3
done
[ "$FOUND" = "1" ] && ok "semantic_search_commits found a real nearest-neighbor match (embedding pipeline caught up after $((i * 3)) s)" || bad "semantic_search_commits never returned a hit within the deadline"

echo "== 8a. GPT-10a -- semantic_search_files (real file-content vector search) =="
# The file-content consumer is independent from the commit consumer. Give it
# a short window after the commit embedding was found; the result is still a
# real MCP response, not a direct database read.
sleep 3
SEMANTIC_FILES="$(mcp_call semantic_search_files "$(jq -n --arg id "$REPO_ID" '{repo_id:$id, query:"a small source file containing an addition helper", limit:5}')" 2>/dev/null || echo '{}')"
echo "$SEMANTIC_FILES" | jq -e '.hits | length >= 1' >/dev/null 2>&1 \
  && ok "semantic_search_files found a real indexed source file" || bad "semantic_search_files returned no indexed file: $SEMANTIC_FILES"

echo "== 9. 7F -- validate_proposed_change (a real, isolated Kubernetes Job) =="
if kubectl get nodes >/dev/null 2>&1; then
  VALIDATE="$(mcp_call validate_proposed_change "$(jq -n --arg id "$REPO_ID" --arg sha "$NEW_SHA" \
    '{repo_id:$id, ref:$sha, image:"docker.io/alpine/git:latest", command:["cat","NOTES.md"], timeout_seconds:180}')")"
  SUCCEEDED="$(echo "$VALIDATE" | jq -r '.succeeded')"
  LOGS="$(echo "$VALIDATE" | jq -r '.logs')"
  if [ "$SUCCEEDED" = "true" ] && echo "$LOGS" | grep -q "proposed by the agent gateway demo"; then
    ok "validate_proposed_change ran a real isolated k8s Job that cloned the proposed commit and read its real content back"
  else
    bad "validate_proposed_change did not succeed as expected: $VALIDATE"
  fi
else
  skip "validate_proposed_change -- no reachable Kubernetes cluster (see k8s/dev-stack/README.md to bring one up)"
fi

echo "== 10. 7E -- list_agent_activity (the provenance ledger) =="
ACTIVITY="$(mcp_call list_agent_activity "$(jq -n --arg id "$REPO_ID" '{repo_id:$id, limit:20}')")"
ACTIONS="$(echo "$ACTIVITY" | jq -r '[.entries[].action] | sort | unique | join(",")')"
echo "$ACTIVITY" | jq -e '.entries | length >= 3' >/dev/null \
  && ok "list_agent_activity reflects the real recorded actions ($ACTIONS)" || bad "expected at least 3 recorded actions, got: $ACTIVITY"

echo "== 11. unauthenticated calls are really rejected at the JSON-RPC level =="
UNAUTH_BODY='{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_repositories","arguments":{}}}'
UNAUTH_RESP="$(curl -s -X POST "$BASE/mcp" \
  -H "Host: 127.0.0.1" -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
  -H "mcp-session-id: $MCP_SESSION" \
  -d "$UNAUTH_BODY" | grep '^data: ' | tail -1 | sed 's/^data: //')"
echo "$UNAUTH_RESP" | jq -e '.error' >/dev/null \
  && ok "a request with no Authorization header is rejected: $(echo "$UNAUTH_RESP" | jq -c '.error')" || bad "expected a JSON-RPC error for an unauthenticated call, got: $UNAUTH_RESP"

echo
echo "== summary: $PASS passed, $FAIL failed, $SKIP skipped =="
[ "$FAIL" = "0" ]
