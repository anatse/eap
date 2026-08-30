#!/bin/sh
# One command for the partner-facing Agent-Ready demo:
#   real MCP lifecycle -> real Kubernetes validation -> real browser captures.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
WEB_BASE="${DEMO_WEB_URL:-https://127.0.0.1:5173}"
STAMP="$(date +%Y%m%d-%H%M%S)"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/agent-showcase-$STAMP}"

mkdir -p "$ARTIFACT_DIR"
echo "Checking API: $BASE/healthz"
if ! APP_BASE_URL="$BASE" AGENT_VALIDATION_IMAGE="${AGENT_VALIDATION_IMAGE:-docker.io/alpine/git:latest}" \
  sh "$DEMO_DIR/preflight-agent-demo.sh" >"$ARTIFACT_DIR/preflight.log" 2>&1; then
  cat "$ARTIFACT_DIR/preflight.log" >&2
  echo "Agent demo preflight failed; fix the reported checks and run it again" >&2
  exit 1
fi
cat "$ARTIFACT_DIR/preflight.log"
echo "Running the real MCP + git + Kubernetes scenario"
if ! APP_BASE_URL="$BASE" AGENT_ARTIFACT_DIR="$ARTIFACT_DIR" \
  "$DEMO_DIR/scenario_agent_showcase.sh" >"$ARTIFACT_DIR/run.log" 2>&1; then
  cat "$ARTIFACT_DIR/run.log"
  exit 1
fi
cat "$ARTIFACT_DIR/run.log"

echo "Capturing browser evidence from $WEB_BASE"
if ! DEMO_WEB_URL="$WEB_BASE" node "$DEMO_DIR/capture_agent_screenshots.mjs" "$ARTIFACT_DIR" \
  >>"$ARTIFACT_DIR/run.log" 2>&1; then
  cat "$ARTIFACT_DIR/run.log"
  exit 1
fi
tail -n 4 "$ARTIFACT_DIR/run.log"

echo
echo "Agent demo complete"
echo "Evidence directory: $ARTIFACT_DIR"
echo "Manifest: $ARTIFACT_DIR/manifest.json"
