#!/bin/sh
# Bounded pilot-release gate.  It deliberately records both successful
# targeted evidence and failures from the complete workspace test: a timeout
# or missing dependency is a release finding, never a silent skip.

set -u

DEMO_DIR="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/pilot-release-gate-$(date -u +%Y%m%d-%H%M%S)}"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
WORKSPACE_TIMEOUT="${PILOT_WORKSPACE_TEST_TIMEOUT_SECONDS:-600}"
SERIAL_TIMEOUT="${PILOT_SERIAL_TEST_TIMEOUT_SECONDS:-900}"
mkdir -p "$ARTIFACT_DIR"

run_status=0
preflight_status=0
backup_clean_status=0
backup_quarantine_status=0
freshness_status=0
workspace_parallel_status=0
workspace_serial_status=0

run_logged() {
  output="$1"
  shift
  "$@" >"$ARTIFACT_DIR/$output" 2>&1
  return $?
}

echo "== pilot release gate =="
echo "artifacts: $ARTIFACT_DIR"
echo "base: $BASE"

run_logged preflight.log env APP_BASE_URL="$BASE" AGENT_REQUIRE_KUBERNETES="${AGENT_REQUIRE_KUBERNETES:-true}" sh "$DEMO_DIR/preflight-agent-demo.sh"
preflight_status=$?
cat "$ARTIFACT_DIR/preflight.log"

run_logged backup-clean.log timeout 300 cargo test --locked -p server restore_quarantines_nothing_when_the_object_snapshot_is_fully_caught_up -- --nocapture
backup_clean_status=$?
run_logged backup-quarantine.log timeout 300 cargo test --locked -p server restore_quarantines_a_ref_whose_object_landed_after_the_object_snapshot -- --nocapture
backup_quarantine_status=$?
run_logged index-freshness.log timeout 300 cargo test --locked -p server search_index_freshness_lag_is_measured_for_real -- --nocapture
freshness_status=$?

# First run the normal parallel workspace command.  It is retained as a
# diagnostic because the historical failure mode was unbounded contention and
# memory growth.  The serialized run below is the pilot release command.
run_logged workspace-parallel.log timeout "$WORKSPACE_TIMEOUT" cargo test --locked --workspace
workspace_parallel_status=$?

if [ -z "${DOCKER_HOST:-}" ] && [ -S "/run/user/$(id -u)/podman/podman.sock" ]; then
  DOCKER_HOST_VALUE="unix:///run/user/$(id -u)/podman/podman.sock"
else
  DOCKER_HOST_VALUE="${DOCKER_HOST:-}"
fi
run_logged workspace-serialized.log env DOCKER_HOST="$DOCKER_HOST_VALUE" timeout "$SERIAL_TIMEOUT" cargo test --locked --workspace -- --test-threads=1
workspace_serial_status=$?

extract_freshness_ms="$(awk '/search index freshness lag baseline:/ { gsub(/[^0-9.]/, "", $7); print $7; exit }' "$ARTIFACT_DIR/index-freshness.log" 2>/dev/null || true)"
if [ -z "$extract_freshness_ms" ]; then
  extract_freshness_ms="null"
else
  extract_freshness_ms="${extract_freshness_ms%.*}"
fi

jq -n \
  --arg generated_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg base "$BASE" \
  --arg artifact_dir "$ARTIFACT_DIR" \
  --arg workspace_timeout "$WORKSPACE_TIMEOUT" \
  --arg serial_timeout "$SERIAL_TIMEOUT" \
  --argjson preflight "$preflight_status" \
  --argjson backup_clean "$backup_clean_status" \
  --argjson backup_quarantine "$backup_quarantine_status" \
  --argjson freshness "$freshness_status" \
  --argjson workspace_parallel "$workspace_parallel_status" \
  --argjson workspace_serial "$workspace_serial_status" \
  --argjson freshness_ms "$extract_freshness_ms" \
  '{schema_version:1,generated_at:$generated_at,base_url:$base,artifact_dir:$artifact_dir,bounds:{parallel_workspace_seconds:($workspace_timeout|tonumber),serialized_workspace_seconds:($serial_timeout|tonumber)},checks:{preflight:{exit_code:$preflight},backup_clean_restore:{exit_code:$backup_clean},backup_quarantine_restore:{exit_code:$backup_quarantine},commit_index_freshness:{exit_code:$freshness,lag_ms:$freshness_ms},workspace_parallel:{exit_code:$workspace_parallel},workspace_serialized:{exit_code:$workspace_serial}},status:(if ($preflight == 0 and $backup_clean == 0 and $backup_quarantine == 0 and $freshness == 0 and $workspace_serial == 0) then "passed" else "failed" end),interpretation:"workspace_parallel is diagnostic; workspace_serialized is the bounded pilot command. Exit code 124 means the configured bound was reached."}' \
  >"$ARTIFACT_DIR/result.json"

cat "$ARTIFACT_DIR/result.json"
jq -e '.status == "passed"' "$ARTIFACT_DIR/result.json" >/dev/null
