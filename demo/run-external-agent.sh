#!/bin/sh
# Run one real external coding agent against the platform MCP endpoint.
#
# This is an adapter, not a second demo scenario: it knows how to create and
# close an Agent Run, but it does not know the solution to the task. The
# prompt, repository scope and OpenSpec identifiers are inputs. The external
# agent must use the run-scoped MCP grant for repository facts and writes.
#
# Default harness: Codex CLI (installed as `codex`). Claude Code is also
# supported with AGENT_HARNESS=claude. A different executable can be selected
# with AGENT_HARNESS_COMMAND. The generated MCP
# configuration contains the short-lived grant only in a private temporary
# directory and is removed on exit.
#
# Required environment:
#   AGENT_COORDINATOR_TOKEN       owner/coordinator token allowed to create a run
#   AGENT_REPO_ID                  implementation repository UUID
#   AGENT_SYSTEM_ID                System UUID
#   AGENT_SPEC_CHANGE_ID           OpenSpec change UUID
#   AGENT_REPOSITORY_CHANGE_ID     adopted repository-change UUID
#   AGENT_TASK_ID                  adopted task UUID
#   AGENT_PROMPT_FILE              task prompt for the external agent
#
# Optional environment:
#   APP_BASE_URL                   default: https://127.0.0.1:8080
#   AGENT_HARNESS                  codex (or claude)
#   AGENT_HARNESS_COMMAND          default: codex
#   AGENT_MCP_TRANSPORT            stdio (default) or http
#   AGENT_MCP_BRIDGE_PATH           path to the stdio bridge when used
#   AGENT_MODEL                    default: claude-sonnet-4-5
#   AGENT_PROVIDER                 default: anthropic
#   AGENT_HARNESS_NAME             default: external-claude-code
#   AGENT_SOURCE_REF               default: master
#   AGENT_FEEDBACK_FILE            reviewer/CI feedback appended to the prompt
#   AGENT_ALLOW_INSECURE_TLS       set to true only for a self-signed dev stand
#   AGENT_ARTIFACT_DIR             default: demo/evidence/external-agent-<stamp>
#   AGENT_WORKDIR                  default: a private temporary directory
#   AGENT_DRY_RUN                  set to true to validate wiring without API call
#
# Example (the coordinator token is never written to the evidence directory):
#   AGENT_COORDINATOR_TOKEN="$TOKEN" \
#   AGENT_REPO_ID="$REPO" AGENT_SYSTEM_ID="$SYSTEM" \
#   AGENT_SPEC_CHANGE_ID="$SPEC_CHANGE" \
#   AGENT_REPOSITORY_CHANGE_ID="$REPOSITORY_CHANGE" AGENT_TASK_ID="$TASK" \
#   AGENT_PROMPT_FILE=demo/fixtures/agent-showcase/external-agent-prompt.md \
#   sh demo/run-external-agent.sh

set -eu

DEMO_DIR="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
MCP_URL="${AGENT_MCP_URL:-$BASE/mcp}"
MCP_TRANSPORT="${AGENT_MCP_TRANSPORT:-stdio}"
HARNESS="${AGENT_HARNESS:-codex}"
HARNESS_COMMAND="${AGENT_HARNESS_COMMAND:-codex}"
MODEL="${AGENT_MODEL:-gpt-5.6-sol}"
PROVIDER="${AGENT_PROVIDER:-openai}"
HARNESS_NAME="${AGENT_HARNESS_NAME:-external-codex}"
SOURCE_REF="${AGENT_SOURCE_REF:-master}"
STAMP="$(date +%Y%m%d-%H%M%S)"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/external-agent-$STAMP}"
BRIDGE_PATH="${AGENT_MCP_BRIDGE_PATH:-$DEMO_DIR/mcp_stdio_bridge.py}"
WORKDIR="${AGENT_WORKDIR:-}"
TEMP_DIR=""
COORDINATOR_TOKEN="${AGENT_COORDINATOR_TOKEN:-}"
RUN_GRANT_TOKEN=""
RUN_ID=""
CONTEXT_PACK_ID=""
MCP_SESSION=""
FINAL_STATUS=""

require_value() {
  variable_name="$1"
  variable_value="$2"
  [ -n "$variable_value" ] || {
    echo "AGENT adapter: $variable_name is required" >&2
    exit 2
  }
}

require_value AGENT_COORDINATOR_TOKEN "$COORDINATOR_TOKEN"
require_value AGENT_REPO_ID "${AGENT_REPO_ID:-}"
require_value AGENT_SYSTEM_ID "${AGENT_SYSTEM_ID:-}"
require_value AGENT_SPEC_CHANGE_ID "${AGENT_SPEC_CHANGE_ID:-}"
require_value AGENT_REPOSITORY_CHANGE_ID "${AGENT_REPOSITORY_CHANGE_ID:-}"
require_value AGENT_TASK_ID "${AGENT_TASK_ID:-}"
require_value AGENT_PROMPT_FILE "${AGENT_PROMPT_FILE:-}"
[ -r "$AGENT_PROMPT_FILE" ] || {
  echo "AGENT adapter: prompt file is not readable: $AGENT_PROMPT_FILE" >&2
  exit 2
}

mkdir -p "$ARTIFACT_DIR"
if [ -z "$WORKDIR" ]; then
  WORKDIR="$(mktemp -d)"
  TEMP_DIR="$WORKDIR"
else
  mkdir -p "$WORKDIR"
fi

cleanup() {
  if [ -n "$RUN_ID" ] && [ -n "$RUN_GRANT_TOKEN" ]; then
    if [ -z "$FINAL_STATUS" ]; then
      FINAL_STATUS="failed"
    fi
    transition_body="$(jq -nc \
      --arg repo "${AGENT_REPO_ID}" --arg run "$RUN_ID" --arg status "$FINAL_STATUS" \
      --arg summary "External harness adapter finished with status $FINAL_STATUS" \
      --arg outcome "$FINAL_STATUS" \
      '{repo_id:$repo,run_id:$run,status:$status,summary:$summary,outcome:$outcome}')"
    mcp_call "$RUN_GRANT_TOKEN" transition_agent_run "$transition_body" \
      >"$ARTIFACT_DIR/07-agent-run-finished.json" 2>/dev/null || true
  fi
  if [ -n "$TEMP_DIR" ]; then
    rm -rf "$TEMP_DIR"
  fi
}
trap cleanup EXIT

curl_insecure=""
case "$BASE" in
  https://*) curl_insecure="-k" ;;
esac
http_curl() {
  if [ -n "$curl_insecure" ]; then
    command curl "$curl_insecure" "$@"
  else
    command curl "$@"
  fi
}

# Every bootstrap call uses a fresh Streamable HTTP session. The external
# harness creates its own session with the child grant from the MCP config.
mcp_call() {
  token="$1"
  tool_name="$2"
  arguments_json="$3"
  init_headers="$(http_curl -sf -i -X POST "$MCP_URL" \
    -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' \
    -H "Authorization: Bearer $token" \
    --data-binary '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"external-agent-adapter","version":"1"}}}')"
  MCP_SESSION="$(printf '%s\n' "$init_headers" | awk 'tolower($1)=="mcp-session-id:" {print $2}' | tr -d '\r' | tail -1)"
  [ -n "$MCP_SESSION" ] || return 1
  body="$(jq -nc --arg name "$tool_name" --argjson args "$arguments_json" \
    '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$name,arguments:$args}}')"
  response="$(http_curl -sf -X POST "$MCP_URL" \
    -H 'Host: 127.0.0.1' -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' \
    -H "mcp-session-id: $MCP_SESSION" -H "Authorization: Bearer $token" \
    --data-binary "$body")" || return 1
  json_line="$(printf '%s\n' "$response" | sed -n 's/^data: //p' | tail -1)"
  [ -n "$json_line" ] || return 1
  if printf '%s\n' "$json_line" | jq -e '.error or .result.isError == true' >/dev/null 2>&1; then
    printf '%s\n' "$json_line" >&2
    return 1
  fi
  printf '%s\n' "$json_line" | jq -c '.result.structuredContent // .result'
}

echo "== External agent adapter against $MCP_URL =="
echo "Harness: $HARNESS_NAME ($HARNESS), model: $MODEL"

require_value AGENT_HARNESS "$HARNESS"
case "$HARNESS" in
  codex|claude) command -v "$HARNESS_COMMAND" >/dev/null 2>&1 || {
    echo "AGENT adapter: $HARNESS executable not found: $HARNESS_COMMAND" >&2
    exit 2
  } ;;
  *)
    echo "AGENT adapter: unsupported built-in harness '$HARNESS'; use codex or claude" >&2
    exit 2
    ;;
esac

RUN_JSON="$(mcp_call "$COORDINATOR_TOKEN" create_agent_run "$(jq -nc \
  --arg repo "${AGENT_REPO_ID}" --arg system "${AGENT_SYSTEM_ID}" \
  --arg spec "${AGENT_SPEC_CHANGE_ID}" --arg rc "${AGENT_REPOSITORY_CHANGE_ID}" \
  --arg task "${AGENT_TASK_ID}" --arg harness "$HARNESS_NAME" \
  --arg provider "$PROVIDER" --arg model "$MODEL" \
  '{repo_id:$repo,system_id:$system,spec_change_id:$spec,repository_change_id:$rc,agent_task_id:$task,harness:$harness,provider:$provider,model_id:$model}')")" \
  || { echo "AGENT adapter: create_agent_run failed" >&2; exit 1; }
echo "$RUN_JSON" | jq 'del(.grant_token)' >"$ARTIFACT_DIR/01-agent-run-created.json"
RUN_ID="$(echo "$RUN_JSON" | jq -r '.id')"
RUN_GRANT_TOKEN="$(echo "$RUN_JSON" | jq -r '.grant_token')"
require_value AgentRun.id "$RUN_ID"
require_value AgentRun.grant_token "$RUN_GRANT_TOKEN"

STARTED="$(mcp_call "$RUN_GRANT_TOKEN" transition_agent_run "$(jq -nc \
  --arg repo "${AGENT_REPO_ID}" --arg run "$RUN_ID" \
  '{repo_id:$repo,run_id:$run,status:"running",summary:"External harness received its run-scoped MCP grant"}')")" \
  || { echo "AGENT adapter: could not start Agent Run" >&2; exit 1; }
echo "$STARTED" >"$ARTIFACT_DIR/02-agent-run-started.json"

PACK="$(mcp_call "$RUN_GRANT_TOKEN" create_context_pack "$(jq -nc \
  --arg repo "${AGENT_REPO_ID}" --arg run "$RUN_ID" --arg ref "$SOURCE_REF" \
  '{repo_id:$repo,run_id:$run,ref:$ref}')")" \
  || { echo "AGENT adapter: could not create Context Pack" >&2; exit 1; }
echo "$PACK" >"$ARTIFACT_DIR/03-context-pack.json"
CONTEXT_PACK_ID="$(echo "$PACK" | jq -r '.id')"
require_value ContextPack.id "$CONTEXT_PACK_ID"
echo "$PACK" | jq -e '.manifest_hash and .source_sha' >/dev/null || {
  echo "AGENT adapter: Context Pack has no manifest hash/source SHA" >&2
  exit 1
}

# The prompt remains an external input. The adapter only supplies factual run
# coordinates so the harness can discover the task and use the typed MCP API.
PROMPT_FILE="$WORKDIR/external-agent-prompt.md"
{
  printf '%s\n\n' "# Platform run context"
  printf '%s\n' "Agent Run: $RUN_ID"
  printf '%s\n' "Context Pack: $CONTEXT_PACK_ID"
  printf '%s\n' "Repository: ${AGENT_REPO_ID}"
  printf '%s\n' "OpenSpec task: ${AGENT_TASK_ID}"
  printf '%s\n\n' "Use the platform MCP server configured for this session. Treat the Context Pack and server-confirmed facts as authoritative."
  cat "$AGENT_PROMPT_FILE"
  if [ -n "${AGENT_FEEDBACK_FILE:-}" ]; then
    printf '\n\n# Feedback to address\n\n'
    cat "$AGENT_FEEDBACK_FILE"
  fi
} >"$PROMPT_FILE"

MCP_CONFIG="$WORKDIR/mcp-config.json"
case "$MCP_TRANSPORT" in
  stdio)
    [ -r "$BRIDGE_PATH" ] || {
      echo "AGENT adapter: MCP bridge is not readable: $BRIDGE_PATH" >&2
      exit 2
    }
    jq -n --arg url "$MCP_URL" --arg token "$RUN_GRANT_TOKEN" --arg bridge "$BRIDGE_PATH" \
      --arg insecure "${AGENT_ALLOW_INSECURE_TLS:-false}" \
      '{mcpServers:{enterprise_git_platform:{command:"python3",args:[$bridge],env:{EGP_MCP_URL:$url,EGP_MCP_BEARER_TOKEN:$token,EGP_MCP_INSECURE_TLS:$insecure}}}}' \
      >"$MCP_CONFIG"
    ;;
  http)
    jq -n --arg url "$MCP_URL" --arg token "$RUN_GRANT_TOKEN" \
      '{mcpServers:{enterprise_git_platform:{type:"http",url:$url,headers:{Authorization:("Bearer "+$token)}}}}' \
      >"$MCP_CONFIG"
    ;;
  *)
    echo "AGENT adapter: AGENT_MCP_TRANSPORT must be stdio or http" >&2
    exit 2
    ;;
esac

cat >"$ARTIFACT_DIR/04-harness-metadata.json" <<EOF
{"harness":"$HARNESS_NAME","provider":"$PROVIDER","model":"$MODEL","mcp_url":"$MCP_URL","mcp_transport":"$MCP_TRANSPORT","run_id":"$RUN_ID","context_pack_id":"$CONTEXT_PACK_ID","prompt_file":"$(basename "$AGENT_PROMPT_FILE")","feedback_supplied":$([ -n "${AGENT_FEEDBACK_FILE:-}" ] && echo true || echo false)}
EOF

if [ "${AGENT_DRY_RUN:-false}" = "true" ]; then
  jq -n --arg harness "$HARNESS_COMMAND" --arg config "$MCP_CONFIG" \
    --arg prompt "$PROMPT_FILE" '{mode:"dry-run",command:$harness,mcp_config:$config,prompt:$prompt}' \
    >"$ARTIFACT_DIR/05-harness-dry-run.json"
  FINAL_STATUS="cancelled"
  echo "Dry run complete; no external model request was sent"
  exit 0
fi

echo "Starting external $HARNESS process"
set +e
if [ "$HARNESS" = "codex" ]; then
  echo "Starting external Codex CLI process"
  if [ "$MCP_TRANSPORT" = "stdio" ]; then
    if [ "${AGENT_CODEX_AUTO_APPROVE:-true}" = "true" ]; then
      "$HARNESS_COMMAND" exec --ephemeral --json --skip-git-repo-check --approve-for-me \
        -C "$WORKDIR" -m "$MODEL" \
        -c 'mcp_servers.enterprise_git_platform.command="python3"' \
        -c "mcp_servers.enterprise_git_platform.args=[\"$BRIDGE_PATH\"]" \
        -c "mcp_servers.enterprise_git_platform.env={EGP_MCP_URL=\"$MCP_URL\",EGP_MCP_BEARER_TOKEN=\"$RUN_GRANT_TOKEN\",EGP_MCP_INSECURE_TLS=\"${AGENT_ALLOW_INSECURE_TLS:-false}\"}" \
        <"$PROMPT_FILE" >"$ARTIFACT_DIR/06-harness-output.jsonl" 2>"$ARTIFACT_DIR/06-harness-stderr.log"
    else
      "$HARNESS_COMMAND" exec --ephemeral --json --skip-git-repo-check -s read-only \
        -C "$WORKDIR" -m "$MODEL" \
        -c 'mcp_servers.enterprise_git_platform.command="python3"' \
        -c "mcp_servers.enterprise_git_platform.args=[\"$BRIDGE_PATH\"]" \
        -c "mcp_servers.enterprise_git_platform.env={EGP_MCP_URL=\"$MCP_URL\",EGP_MCP_BEARER_TOKEN=\"$RUN_GRANT_TOKEN\",EGP_MCP_INSECURE_TLS=\"${AGENT_ALLOW_INSECURE_TLS:-false}\"}" \
        <"$PROMPT_FILE" >"$ARTIFACT_DIR/06-harness-output.jsonl" 2>"$ARTIFACT_DIR/06-harness-stderr.log"
    fi
  else
    EGP_MCP_BEARER_TOKEN="$RUN_GRANT_TOKEN" "$HARNESS_COMMAND" exec --ephemeral --json --skip-git-repo-check --approve-for-me \
      -C "$WORKDIR" -m "$MODEL" \
      -c "mcp_servers.enterprise_git_platform.url=\"$MCP_URL\"" \
      -c 'mcp_servers.enterprise_git_platform.bearer_token_env_var="EGP_MCP_BEARER_TOKEN"' \
      <"$PROMPT_FILE" >"$ARTIFACT_DIR/06-harness-output.jsonl" 2>"$ARTIFACT_DIR/06-harness-stderr.log"
  fi
else
  echo "Starting external Claude Code process"
  if [ "${AGENT_ALLOW_INSECURE_TLS:-false}" = "true" ]; then
    NODE_TLS_REJECT_UNAUTHORIZED=0 "$HARNESS_COMMAND" --print --verbose --no-session-persistence \
      --output-format stream-json --strict-mcp-config --mcp-config "$MCP_CONFIG" \
      --model "$MODEL" --permission-mode dontAsk --allowed-tools ToolSearch 'mcp__enterprise_git_platform__*' --add-dir "$WORKDIR" \
      <"$PROMPT_FILE" >"$ARTIFACT_DIR/06-harness-output.jsonl" 2>"$ARTIFACT_DIR/06-harness-stderr.log"
  else
    "$HARNESS_COMMAND" --print --verbose --no-session-persistence \
      --output-format stream-json --strict-mcp-config --mcp-config "$MCP_CONFIG" \
      --model "$MODEL" --permission-mode dontAsk --allowed-tools ToolSearch 'mcp__enterprise_git_platform__*' --add-dir "$WORKDIR" \
      <"$PROMPT_FILE" >"$ARTIFACT_DIR/06-harness-output.jsonl" 2>"$ARTIFACT_DIR/06-harness-stderr.log"
  fi
fi
HARNESS_EXIT=$?
set -e

# Claude can report a denied MCP call in a successful process envelope. Treat
# that as a failed harness run so a coordinator never records a false green.
if [ "$HARNESS_EXIT" -eq 0 ] && [ -s "$ARTIFACT_DIR/06-harness-output.jsonl" ] && \
  rg -q '"subtype":"permission_denied"|"error":"authentication_failed"|"is_error":true' \
    "$ARTIFACT_DIR/06-harness-output.jsonl"; then
  HARNESS_EXIT=1
fi
if [ "$HARNESS_EXIT" -eq 0 ] && [ -s "$ARTIFACT_DIR/06-harness-output.jsonl" ] && \
  ! rg -q 'mcp__enterprise_git_platform__|"server":"enterprise_git_platform"' "$ARTIFACT_DIR/06-harness-output.jsonl"; then
  echo "AGENT adapter: external process completed without calling a platform MCP tool" >&2
  HARNESS_EXIT=1
fi

# Do not put the grant in evidence even if a third-party harness echoes its
# MCP configuration or prompt. The token alphabet is URL-safe in this API.
if [ -s "$ARTIFACT_DIR/06-harness-output.jsonl" ]; then
  sed "s/$RUN_GRANT_TOKEN/[redacted-grant]/g" \
    "$ARTIFACT_DIR/06-harness-output.jsonl" >"$WORKDIR/harness-output-redacted.jsonl"
  mv "$WORKDIR/harness-output-redacted.jsonl" "$ARTIFACT_DIR/06-harness-output.jsonl"
fi

if [ "$HARNESS_EXIT" -eq 0 ]; then
  FINAL_STATUS="completed"
  echo "External harness completed successfully"
else
  FINAL_STATUS="failed"
  echo "External harness exited with status $HARNESS_EXIT" >&2
  exit "$HARNESS_EXIT"
fi
