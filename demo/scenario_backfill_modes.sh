#!/bin/sh
# Real startup-backfill acceptance scenario.
#
# Runs the release server three times on private ports and records the
# operational projection exposed by task 3.3.  Each process owns its PID and
# is stopped by this script; the demo server on :8080 is never touched.

set -eu

ROOT_DIR=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
BINARY=${SERVER_BINARY:-$ROOT_DIR/target/release/server}
DATABASE_URL_VALUE=${DATABASE_URL:-postgres://platform:platform@127.0.0.1:5432/platform}
ARTIFACT_DIR=${AGENT_ARTIFACT_DIR:-$ROOT_DIR/demo/evidence/backfill-modes-$(date +%Y%m%d-%H%M%S)}
PORT_BASE=${BACKFILL_DEMO_PORT_BASE:-18080}
SEARCH_INDEX_DIR=${APP_SEARCH_INDEX_DIR:-$ARTIFACT_DIR/search-index}

mkdir -p "$ARTIFACT_DIR"

if [ ! -x "$BINARY" ]; then
  echo "server binary not found or not executable: $BINARY" >&2
  exit 2
fi

curl_json() {
  curl -fsS "http://127.0.0.1:$1/ops/backfills"
}

wait_for_backfills() {
  port=$1
  deadline=$(($(date +%s) + 30))
  while [ "$(date +%s)" -lt "$deadline" ]; do
    if curl_json "$port" >"$ARTIFACT_DIR/$2.json" 2>/dev/null; then
      # The registry is populated asynchronously.  Empty is a valid result
      # only for the explicit off mode, handled by the caller.
      return 0
    fi
    sleep 1
  done
  echo "server did not expose /ops/backfills on port $port" >&2
  return 1
}

run_mode() {
  mode=$1
  port=$2
  label=$3
  prefix=$ARTIFACT_DIR/$label
  echo "== starting APP_INTELLIGENCE_BACKFILL_MODE=$mode on :$port =="
  APP_DATABASE_URL="$DATABASE_URL_VALUE" \
  APP_BIND_ADDR="127.0.0.1:$port" \
  APP_SSH_BIND_ADDR="127.0.0.1:$((port + 1000))" \
  APP_TLS_ENABLED=false \
  APP_INTELLIGENCE_ENABLED=true \
  APP_INTELLIGENCE_BACKFILL_MODE="$mode" \
  APP_SEARCH_INDEX_DIR="$SEARCH_INDEX_DIR" \
  APP_REPO_ROOT="$ROOT_DIR/demo/data/repos" \
  APP_SSH_HOST_KEY_PATH="$ROOT_DIR/demo/data/ssh_host_key" \
  APP_VALIDATION_IMAGE_ALLOWLIST="docker.io/alpine/git:latest" \
  "$BINARY" >"$prefix.log" 2>&1 &
  pid=$!
  trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT INT TERM

  wait_for_backfills "$port" "$mode"
  # Give the spawned tasks a short, deterministic observation window so the
  # evidence contains queued/running/finished state whenever the corpus is
  # non-empty.
  sleep "${BACKFILL_OBSERVE_SECONDS:-5}"
  curl_json "$port" >"$prefix-final.json"

  if [ "$mode" = off ]; then
    if jq -e 'any(.[]; .name | startswith("semantic-"))' "$prefix-final.json" >/dev/null; then
      echo "off mode unexpectedly registered a semantic backfill" >&2
      return 1
    fi
  else
    jq -e --arg mode "$mode" \
      'any(.[]; (.name | startswith("semantic-")) and .mode == $mode and (.stage == "queued" or .stage == "running" or .stage == "finished" or .stage == "failed"))' \
      "$prefix-final.json" >/dev/null
  fi

  jq --arg mode "$mode" '{mode:$mode, observed_at:(now|todateiso8601), backfills:.}' "$prefix-final.json" >"$prefix-report.json"
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  trap - EXIT INT TERM
  echo "evidence: $prefix-report.json"
}

run_mode missing "$PORT_BASE" first-missing
run_mode missing "$((PORT_BASE + 1))" repeat-missing
run_mode full "$((PORT_BASE + 2))" explicit-full
run_mode off "$((PORT_BASE + 3))" disabled-off

cat >"$ARTIFACT_DIR/README.txt" <<EOF
Backfill mode acceptance evidence

The two missing runs are the first-run recovery and ordinary restart cases.
The full run is explicit operator-requested reindexing.
The off run proves semantic startup backfills are not registered.
Each report contains mode, stage, processed, skipped, failed, error and UTC
timestamps returned by GET /ops/backfills.
EOF

echo "PASS: backfill mode evidence written to $ARTIFACT_DIR"
