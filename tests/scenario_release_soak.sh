#!/usr/bin/env bash
# Measure one already-running release process after startup backfill warm-up.
# The PID is intentionally never restarted: restarting would hide a leak.
set -Eeuo pipefail

BASE_URL="${BASE_URL:-https://127.0.0.1:8080}"
AUTH_TOKEN="${AUTH_TOKEN:-}"
SERVER_PID="${SERVER_PID:-}"
SERVER_PID_FILE="${SERVER_PID_FILE:-demo/server.pid}"
ARTIFACT_DIR="${ARTIFACT_DIR:-demo/evidence/release-soak-$(date +%Y%m%d-%H%M%S)}"
WARMUP_TIMEOUT_SECONDS="${WARMUP_TIMEOUT_SECONDS:-900}"
SOAK_SECONDS="${SOAK_SECONDS:-1800}"
SAMPLE_INTERVAL_SECONDS="${SAMPLE_INTERVAL_SECONDS:-5}"
RSS_GROWTH_BUDGET_KB="${RSS_GROWTH_BUDGET_KB:-262144}"
CPU_BUDGET_PERCENT="${CPU_BUDGET_PERCENT:-2.0}"
THREAD_GROWTH_BUDGET="${THREAD_GROWTH_BUDGET:-2}"

[[ -n "$SERVER_PID" || -f "$SERVER_PID_FILE" ]] || { echo "set SERVER_PID or SERVER_PID_FILE" >&2; exit 2; }
[[ -n "$SERVER_PID" ]] || SERVER_PID="$(<"$SERVER_PID_FILE")"
[[ "$SERVER_PID" =~ ^[0-9]+$ ]] || { echo "invalid server PID" >&2; exit 2; }
[[ "$SOAK_SECONDS" =~ ^[0-9]+$ && "$SOAK_SECONDS" -gt 0 ]] || { echo "SOAK_SECONDS must be positive" >&2; exit 2; }
[[ "$SAMPLE_INTERVAL_SECONDS" =~ ^[0-9]+$ && "$SAMPLE_INTERVAL_SECONDS" -gt 0 ]] || { echo "SAMPLE_INTERVAL_SECONDS must be positive" >&2; exit 2; }
mkdir -p "$ARTIFACT_DIR"

curl_args=(-sS -k -f)
get_backfills() {
  if [[ -n "$AUTH_TOKEN" ]]; then
    curl "${curl_args[@]}" -H "Authorization: Bearer $AUTH_TOKEN" "$BASE_URL/ops/backfills"
  else
    curl "${curl_args[@]}" "$BASE_URL/ops/backfills"
  fi
}
proc_row() {
  printf '%s %s %s\n' \
    "$(awk '/^VmRSS:/ {print $2}' "/proc/$SERVER_PID/status")" \
    "$(awk '{print $14 + $15}' "/proc/$SERVER_PID/stat")" \
    "$(awk '/^Threads:/ {print $2}' "/proc/$SERVER_PID/status")"
}

warmup_file="$ARTIFACT_DIR/warmup-final.json"
deadline=$(( $(date +%s) + WARMUP_TIMEOUT_SECONDS ))
while :; do
  [[ -r "/proc/$SERVER_PID/status" ]] || { echo "server exited during warm-up; no restart attempted" >&2; exit 1; }
  if backfills="$(get_backfills 2>/dev/null)"; then
    if printf '%s' "$backfills" | jq -e 'type == "array" and length > 0 and any(.[]; .stage == "failed")' >/dev/null; then
      printf '%s\n' "$backfills" >"$warmup_file"; echo "backfill failed" >&2; exit 1
    fi
    if printf '%s' "$backfills" | jq -e 'type == "array" and length > 0 and all(.[]; .stage == "finished")' >/dev/null; then
      printf '%s\n' "$backfills" >"$warmup_file"; break
    fi
  fi
  (( $(date +%s) < deadline )) || { echo "warm-up timeout" >&2; exit 1; }
  sleep 1
done

clk_tck="$(getconf CLK_TCK)"
series="$ARTIFACT_DIR/soak.csv"
printf 'timestamp,elapsed_seconds,rss_kb,cpu_percent,threads\n' >"$series"
start_ns="$(date +%s%N)"
prev_ns="$start_ns"
prev_ticks="$(proc_row | awk '{print $2}')"
initial_rss="$(proc_row | awk '{print $1}')"
initial_threads="$(proc_row | awk '{print $3}')"
sample() {
  local now_ns row rss ticks threads cpu
  now_ns="$(date +%s%N)"
  row="$(proc_row)"
  rss="$(awk '{print $1}' <<<"$row")"; ticks="$(awk '{print $2}' <<<"$row")"; threads="$(awk '{print $3}' <<<"$row")"
  cpu="$(awk -v dt="$((ticks-prev_ticks))" -v hz="$clk_tck" -v ns="$((now_ns-prev_ns))" 'BEGIN { if (ns <= 0) print 0; else printf "%.4f", dt / hz / (ns / 1000000000) * 100 }')"
  printf '%s,%.3f,%s,%s,%s\n' "$(date --iso-8601=seconds)" "$(( (now_ns-start_ns)/1000000000 )).$(( ((now_ns-start_ns)/1000000) % 1000 ))" "$rss" "$cpu" "$threads" >>"$series"
  prev_ns="$now_ns"; prev_ticks="$ticks"
}
sample
end_at=$(( $(date +%s) + SOAK_SECONDS ))
while (( $(date +%s) < end_at )); do
  sleep "$SAMPLE_INTERVAL_SECONDS"
  [[ -r "/proc/$SERVER_PID/status" ]] || { echo "server exited during soak; no restart attempted" >&2; exit 1; }
  sample
done

final_rss="$(tail -n 1 "$series" | cut -d, -f3)"
peak_rss="$(awk -F, 'NR > 1 { if ($3 > max) max=$3 } END { print max + 0 }' "$series")"
avg_cpu="$(awk -F, 'NR > 1 { sum += $4; n++ } END { if (n) printf "%.4f", sum/n; else print 0 }' "$series")"
max_threads="$(awk -F, 'NR > 1 { if ($5 > max) max=$5 } END { print max + 0 }' "$series")"
rss_growth=$((final_rss-initial_rss)); peak_growth=$((peak_rss-initial_rss)); thread_growth=$((max_threads-initial_threads))
continued_growth="$(awk -F, 'NR > 3 { if (p2 != "" && p1 > p2 && $3 > p1) yes=1; p2=p1; p1=$3 } END { print (yes ? "true" : "false") }' "$series")"
failures=()
awk -v a="$rss_growth" -v b="$RSS_GROWTH_BUDGET_KB" 'BEGIN { exit !(a > b) }' && failures+=(rss_growth_budget_exceeded) || true
awk -v a="$avg_cpu" -v b="$CPU_BUDGET_PERCENT" 'BEGIN { exit !(a > b) }' && failures+=(average_cpu_budget_exceeded) || true
(( thread_growth <= THREAD_GROWTH_BUDGET )) || failures+=(thread_growth_budget_exceeded)
status=passed; (( ${#failures[@]} == 0 )) || status=failed
failure_json='[]'; (( ${#failures[@]} == 0 )) || failure_json="$(printf '%s\n' "${failures[@]}" | jq -R -s 'split("\n") | map(select(length > 0))')"
jq -n --arg status "$status" --arg pid "$SERVER_PID" --arg base "$BASE_URL" --arg series "$series" --arg warmup "$warmup_file" --argjson soak "$SOAK_SECONDS" --argjson interval "$SAMPLE_INTERVAL_SECONDS" --argjson initial "$initial_rss" --argjson final "$final_rss" --argjson peak "$peak_rss" --argjson growth "$rss_growth" --argjson peak_growth "$peak_growth" --argjson rss_budget "$RSS_GROWTH_BUDGET_KB" --argjson cpu "$avg_cpu" --argjson cpu_budget "$CPU_BUDGET_PERCENT" --argjson initial_threads "$initial_threads" --argjson max_threads "$max_threads" --argjson thread_growth "$thread_growth" --argjson thread_budget "$THREAD_GROWTH_BUDGET" --argjson continued "$continued_growth" --argjson failures "$failure_json" '{schema_version:1,status:$status,process:{pid:($pid|tonumber),base_url:$base,restarted:false},warmup:{completed:true,backfills_file:$warmup},soak:{duration_seconds:$soak,sample_interval_seconds:$interval,series_file:$series},rss:{initial_kb:$initial,final_kb:$final,peak_kb:$peak,final_growth_kb:$growth,peak_growth_kb:$peak_growth,growth_budget_kb:$rss_budget,continued_growth:$continued},cpu:{average_percent:$cpu,budget_percent:$cpu_budget},threads:{initial:$initial_threads,max:$max_threads,growth:$thread_growth,growth_budget:$thread_budget},failures:$failures}' >"$ARTIFACT_DIR/result.json"
printf '%s\n' "release soak $status: RSS ${rss_growth} KiB, average CPU ${avg_cpu}%, threads +${thread_growth}" | tee "$ARTIFACT_DIR/result.txt"
[[ "$status" == passed ]]