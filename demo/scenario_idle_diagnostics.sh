#!/bin/sh
# Task 4.2: capture a truthful idle-resource regression report.
#
# The scenario is intentionally process-oriented.  The server currently
# exposes backfill progress in its structured log, while RSS/CPU/thread
# counters are authoritative in /proc.  No HTTP request is made during the
# idle window, so the measurement cannot be polluted by the checker itself.
#
# Usage:
#   SERVER_PID=123 SERVER_LOG=demo/server.log \
#     AGENT_ARTIFACT_DIR=demo/evidence/idle-diagnostics \
#     ./demo/scenario_idle_diagnostics.sh

set -eu

DEMO_DIR="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/idle-diagnostics-$(date -u +%Y%m%d-%H%M%S)}"
PID_FILE="${SERVER_PID_FILE:-$DEMO_DIR/server.pid}"
SERVER_LOG="${SERVER_LOG:-$DEMO_DIR/server.log}"
WARMUP_TIMEOUT_SECONDS="${WARMUP_TIMEOUT_SECONDS:-300}"
IDLE_SECONDS="${IDLE_SECONDS:-30}"
SAMPLE_INTERVAL_SECONDS="${SAMPLE_INTERVAL_SECONDS:-5}"
RSS_GROWTH_BUDGET_KIB="${RSS_GROWTH_BUDGET_KIB:-262144}"
CPU_BUDGET_PERCENT="${CPU_BUDGET_PERCENT:-2}"
THREAD_GROWTH_BUDGET="${THREAD_GROWTH_BUDGET:-2}"
BACKFILL_MODE="${APP_INTELLIGENCE_BACKFILL_MODE:-missing}"

mkdir -p "$ARTIFACT_DIR"

need_command() {
  command -v "$1" >/dev/null 2>&1 || {
    echo "FAIL: required command is missing: $1" >&2
    exit 1
  }
}

need_command jq
need_command awk
need_command date

if [ -n "${SERVER_PID:-}" ]; then
  PID="$SERVER_PID"
elif [ -f "$PID_FILE" ]; then
  PID="$(sed -n '1p' "$PID_FILE")"
else
  echo "FAIL: SERVER_PID or SERVER_PID_FILE is required; refusing to guess a process" >&2
  exit 1
fi

case "$PID" in
  *[!0-9]*|'') echo "FAIL: invalid server PID: $PID" >&2; exit 1 ;;
esac
[ -r "/proc/$PID/stat" ] || { echo "FAIL: server process $PID is not readable in /proc" >&2; exit 1; }

now_ms() { date +%s%3N; }

snapshot() {
  label="$1"
  timestamp_ms="$2"
  [ -r "/proc/$PID/stat" ] || return 1
  stat_values="$(awk 'match($0, /^([0-9]+) \((.*)\) (.*)$/, m) { print m[3] }' "/proc/$PID/stat")"
  # The post-comm fragment starts at stat field 3: utime/stime are its
  # fields 12/13.  Keeping this parser here avoids a dependency on ps --
  # /proc is also what the release-soak evidence uses.
  cpu_ticks="$(printf '%s\n' "$stat_values" | awk '{print $12 + $13}')"
  rss_kib="$(awk '$1 == "VmRSS:" {print $2; found=1} END {if (!found) print 0}' "/proc/$PID/status")"
  threads="$(awk '$1 == "Threads:" {print $2; found=1} END {if (!found) print 0}' "/proc/$PID/status")"
  jq -n --arg label "$label" --argjson timestamp_ms "$timestamp_ms" \
    --argjson pid "$PID" --argjson cpu_ticks "$cpu_ticks" \
    --argjson rss_kib "$rss_kib" --argjson threads "$threads" \
    '{label:$label,timestamp_ms:$timestamp_ms,pid:$pid,cpu_ticks:$cpu_ticks,rss_kib:$rss_kib,threads:$threads}'
}

BEFORE_LOG_BYTES=0
if [ -f "$SERVER_LOG" ]; then
  BEFORE_LOG_BYTES="$(wc -c <"$SERVER_LOG" | tr -d ' ')"
fi
before_json="$(snapshot before-warmup "$(now_ms)")" || { echo "FAIL: server exited before warm-up snapshot" >&2; exit 1; }
printf '%s\n' "$before_json" >"$ARTIFACT_DIR/before-warmup.json"

expected_backfills="code-search"
case "$BACKFILL_MODE" in
  off) ;;
  missing|full)
    expected_backfills="$expected_backfills semantic-file semantic-merge-request semantic-specification semantic-architecture semantic-decision"
    ;;
  *) echo "FAIL: APP_INTELLIGENCE_BACKFILL_MODE must be off, missing or full (got $BACKFILL_MODE)" >&2; exit 1 ;;
esac

log_has_finished() {
  name="$1"
  [ -f "$SERVER_LOG" ] || return 1
  # JSON logs are read from the current run's suffix only.  A pre-existing
  # completed line is not evidence that this invocation observed warm-up.
  tail -c +$((BEFORE_LOG_BYTES + 1)) "$SERVER_LOG" 2>/dev/null \
    | jq -R -s --arg name "$name" '[split("\n")[] | select(length > 0) | fromjson? | select(.fields.message == "index backfill finished" and .fields.backfill == $name)] | length > 0' \
    | grep -q true
}

deadline=$(( $(date +%s) + WARMUP_TIMEOUT_SECONDS ))
warmup_status="observed"
while :; do
  missing=""
  for backfill in $expected_backfills; do
    if ! log_has_finished "$backfill"; then missing="$missing $backfill"; fi
  done
  if [ -z "$missing" ]; then break; fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    warmup_status="timeout"
    break
  fi
  sleep 1
done

warmup_json="$(snapshot warmup-final "$(now_ms)")" || { echo "FAIL: server exited before idle window" >&2; exit 1; }
printf '%s\n' "$warmup_json" >"$ARTIFACT_DIR/warmup-final.json"

if [ "$warmup_status" != "observed" ]; then
  jq -n --arg status "$warmup_status" --arg missing "$missing" \
    '{status:$status,missing_backfills:($missing|ltrimstr(" ")|split(" ")|map(select(length > 0)))}' \
    >"$ARTIFACT_DIR/warmup-failure.json"
  echo "FAIL: warm-up did not finish within ${WARMUP_TIMEOUT_SECONDS}s; missing:$missing" >&2
  exit 1
fi

printf 'timestamp_ms,rss_kib,cpu_ticks,threads\n' >"$ARTIFACT_DIR/idle.csv"
start_json="$warmup_json"
start_ms="$(echo "$start_json" | jq -r '.timestamp_ms')"
start_ticks="$(echo "$start_json" | jq -r '.cpu_ticks')"
start_rss="$(echo "$start_json" | jq -r '.rss_kib')"
start_threads="$(echo "$start_json" | jq -r '.threads')"
sample_count=0
last_json="$start_json"
while [ $(( $(now_ms) - start_ms )) -lt $((IDLE_SECONDS * 1000)) ]; do
  sleep "$SAMPLE_INTERVAL_SECONDS"
  current_json="$(snapshot idle "$(now_ms)")" || { echo "FAIL: server exited during idle window" >&2; exit 1; }
  echo "$current_json" | jq -r '[.timestamp_ms,.rss_kib,.cpu_ticks,.threads] | @csv' >>"$ARTIFACT_DIR/idle.csv"
  printf '%s\n' "$current_json" >>"$ARTIFACT_DIR/idle.jsonl"
  last_json="$current_json"
  sample_count=$((sample_count + 1))
done

end_ms="$(echo "$last_json" | jq -r '.timestamp_ms')"
end_ticks="$(echo "$last_json" | jq -r '.cpu_ticks')"
end_rss="$(echo "$last_json" | jq -r '.rss_kib')"
end_threads="$(echo "$last_json" | jq -r '.threads')"
clock_ticks="$(getconf CLK_TCK 2>/dev/null || echo 100)"
elapsed_seconds="$(awk -v a="$start_ms" -v b="$end_ms" 'BEGIN {printf "%.3f", (b-a)/1000}')"
cpu_percent="$(awk -v ticks="$((end_ticks - start_ticks))" -v hz="$clock_ticks" -v seconds="$elapsed_seconds" 'BEGIN {if (seconds <= 0) print 0; else printf "%.4f", ticks / hz / seconds * 100}')"
rss_growth=$((end_rss - start_rss))
thread_growth=$((end_threads - start_threads))

violations="[]"
[ "$warmup_status" = "observed" ] || violations="$(echo "$violations" | jq '. + ["warmup_not_observed"]')"
awk -v actual="$cpu_percent" -v budget="$CPU_BUDGET_PERCENT" 'BEGIN {exit !(actual > budget)}' \
  && violations="$(echo "$violations" | jq --arg v "idle_cpu_above_budget" '. + [$v]')" || true
[ "$rss_growth" -le "$RSS_GROWTH_BUDGET_KIB" ] || violations="$(echo "$violations" | jq '. + ["rss_growth_above_budget"]')"
[ "$thread_growth" -le "$THREAD_GROWTH_BUDGET" ] || violations="$(echo "$violations" | jq '. + ["thread_growth_above_budget"]')"

status="passed"
[ "$(echo "$violations" | jq 'length')" -eq 0 ] || status="failed"
jq -n \
  --arg generated_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg status "$status" --arg warmup_status "$warmup_status" \
  --arg mode "$BACKFILL_MODE" --argjson pid "$PID" \
  --argjson before "$before_json" --argjson warmup "$warmup_json" --argjson final "$last_json" \
  --argjson sample_count "$sample_count" --argjson idle_seconds "$IDLE_SECONDS" \
  --argjson rss_growth_kib "$rss_growth" --argjson thread_growth "$thread_growth" \
  --argjson cpu_percent "$cpu_percent" --argjson violations "$violations" \
  --argjson rss_budget "$RSS_GROWTH_BUDGET_KIB" --argjson cpu_budget "$CPU_BUDGET_PERCENT" \
  --argjson thread_budget "$THREAD_GROWTH_BUDGET" \
  '{schema_version:1,generated_at:$generated_at,status:$status,pid:$pid,backfill_mode:$mode,warmup:{status:$warmup_status,before:$before,after:$warmup},idle:{duration_seconds:$idle_seconds,samples:$sample_count,start:$warmup,final:$final,rss_growth_kib:$rss_growth_kib,cpu_percent_one_logical_cpu:$cpu_percent,thread_growth:$thread_growth},budgets:{rss_growth_kib:$rss_budget,cpu_percent_one_logical_cpu:$cpu_budget,thread_growth:$thread_budget},violations:$violations,evidence:{before_warmup:"before-warmup.json",warmup_final:"warmup-final.json",samples:"idle.csv"}}' \
  >"$ARTIFACT_DIR/result.json"

echo "idle diagnostics: $status"
echo "warm-up: $warmup_status; idle samples: $sample_count"
echo "CPU: ${cpu_percent}% / budget ${CPU_BUDGET_PERCENT}%; RSS delta: ${rss_growth} KiB / budget ${RSS_GROWTH_BUDGET_KIB} KiB; threads delta: ${thread_growth} / budget ${THREAD_GROWTH_BUDGET}"
echo "evidence: $ARTIFACT_DIR"
[ "$status" = "passed" ]
