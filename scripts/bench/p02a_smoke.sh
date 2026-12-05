#!/bin/sh
# P0.2a Measurement Setup — free smoke check of benchmark tooling.
#
# Runs the collector + manifest generator against the committed raw historical
# measurements dump (no MCP, no network, no production change, no cost).
# Exits non-zero on any failure so it can gate a CI step.
#
# Usage: ./scripts/bench/p02a_smoke.sh
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

RAW="$REPO_ROOT/openspec/changes/performance-resource-efficiency-audit/evidence/measurements/historical_runs_sample_2026-12-05.json"
STATS="$REPO_ROOT/tmp/p02a_historical_runs_stats.json"
MANIFEST="$REPO_ROOT/tmp/p02a_environment_manifest.json"

mkdir -p "$REPO_ROOT/tmp"
MANIFEST="$REPO_ROOT/tmp/p02a_environment_manifest.json"

echo "[smoke] raw dump present:" "$RAW"
test -f "$RAW"

echo "[smoke] run collector"
python3 "$SCRIPT_DIR/p02a_collect.py" --input "$RAW" --out "$STATS"

echo "[smoke] validate stats JSON"
python3 -c "import json; d=json.load(open('$STATS')); a=d['acceptance']; assert a['every_terminal_run_has_created_at_and_status']; print('stats OK, runs=', d['run_count'], 'statuses=', d['by_status'], 'acceptance_passed=', a['every_terminal_run_has_created_at_and_status'])"

echo "[smoke] run manifest generator"
python3 "$SCRIPT_DIR/p02a_manifest.py" --out "$MANIFEST" --fixture-sha "7610c7238" --acceptance-contract "P0.2a first wave: D1-D3 fixtures, independent acceptance checks"

echo "[smoke] validate manifest JSON"
python3 -c "import json; d=json.load(open('$MANIFEST')); print('manifest OK, eap_sha=', d['eap']['commit_sha'])"

echo "[smoke] ALL CHECKS PASSED"
