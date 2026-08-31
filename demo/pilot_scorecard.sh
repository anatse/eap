#!/bin/sh
# Build a neutral Pilot Scorecard from a machine-readable scenario export.
#
# The generator never invents a control-run result or an efficiency uplift.
# Missing evidence is represented as unavailable, so the same artifact can
# be extended when a standard-Git control run is captured later.

set -eu

if [ "$#" -lt 1 ]; then
  echo "usage: $0 EVIDENCE_DIR [OUTPUT_JSON]" >&2
  exit 2
fi
EVIDENCE_DIR="$1"
OUTPUT_JSON="$EVIDENCE_DIR/scorecard.json"
if [ "$#" -ge 2 ]; then
  OUTPUT_JSON="$2"
fi
MANIFEST="$EVIDENCE_DIR/manifest.json"
RESULT="$EVIDENCE_DIR/result.json"

[ -f "$MANIFEST" ] || { echo "manifest not found: $MANIFEST" >&2; exit 1; }
[ -f "$RESULT" ] || { echo "result not found: $RESULT" >&2; exit 1; }

result_status="$(jq -r '.status' "$RESULT")"
passed="$(jq -r '.passed // 0' "$RESULT")"
failed="$(jq -r '.failed // 0' "$RESULT")"
system_id="$(jq -r '.system_id // empty' "$MANIFEST")"
spec_change_id="$(jq -r '.pilot.spec_change_id // empty' "$MANIFEST")"
repository_count="$(jq -r '.implementation_repo_count // (.pilot.repository_changes | length) // 0' "$MANIFEST")"
run_count="$(jq -r '.pilot.repository_changes | length // 0' "$MANIFEST")"
commit_count="$(jq -r '[.pilot.repository_changes[] | select(.commit != null)] | length' "$MANIFEST")"
mr_count="$(jq -r '[.pilot.repository_changes[] | select(.merge_request_id != null)] | length' "$MANIFEST")"
context_pack_count="$(find "$EVIDENCE_DIR" -maxdepth 1 -name 'pilot-agent-*-context-pack.json' -type f | wc -l | tr -d ' ')"
denied_operation_count="$(find "$EVIDENCE_DIR" -maxdepth 1 -name '*out-of-scope.json' -type f | wc -l | tr -d ' ')"
explicit_revocation_count="$(find "$EVIDENCE_DIR" -maxdepth 1 -name '*-revoked.json' -type f | wc -l | tr -d ' ')"

start_ms="$(jq -r '[.pilot.windows[]?.start_ms] | if length == 0 then empty else min end' "$MANIFEST")"
end_ms="$(jq -r '[.pilot.windows[]?.end_ms] | if length == 0 then empty else max end' "$MANIFEST")"
if [ -n "$start_ms" ] && [ -n "$end_ms" ]; then
  elapsed_ms=$((end_ms - start_ms))
else
  elapsed_ms=""
fi

trace_complete=true
for label in one two; do
  for suffix in run-completed context-pack task-completed workspace-commit merge-request; do
    [ -f "$EVIDENCE_DIR/pilot-agent-$label-$suffix.json" ] || trace_complete=false
  done
done

if [ -n "$elapsed_ms" ]; then
  elapsed_json="$elapsed_ms"
else
  elapsed_json=null
fi

jq -n \
  --arg generated_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg scenario "$(jq -r '.scenario' "$RESULT")" \
  --arg status "$result_status" \
  --arg system_id "$system_id" \
  --arg spec_change_id "$spec_change_id" \
  --argjson passed "$passed" \
  --argjson failed "$failed" \
  --argjson repository_count "$repository_count" \
  --argjson run_count "$run_count" \
  --argjson commit_count "$commit_count" \
  --argjson mr_count "$mr_count" \
  --argjson context_pack_count "$context_pack_count" \
  --argjson denied_operation_count "$denied_operation_count" \
  --argjson explicit_revocation_count "$explicit_revocation_count" \
  --argjson elapsed_ms "$elapsed_json" \
  --argjson trace_complete "$trace_complete" \
  '{schema_version:1,generated_at:$generated_at,scenario:$scenario,platform:{status:$status,system_id:$system_id,spec_change_id:$spec_change_id,implementation_repositories:$repository_count,agent_runs:$run_count,context_packs:$context_pack_count,commits:$commit_count,merge_requests:$mr_count,scenario_checks:{passed:$passed,failed:$failed},agent_execution_window_ms:$elapsed_ms,trace_completeness:$trace_complete,denied_operations:$denied_operation_count,explicit_grant_revocation_assertions:$explicit_revocation_count,human_effort:"unavailable",clarifications:"unavailable",ci_review_iterations:"unavailable",first_pass_success:"unavailable",usage:"unavailable",cost:"unavailable"},control_run:{status:"unavailable",reason:"standard-Git control evidence was not supplied"},go_no_go:{status:"not_ready",reason:"control run and remaining pilot gates are not yet evidenced"}}' \
  >"$OUTPUT_JSON"

OUTPUT_MD="$(printf '%s\n' "$OUTPUT_JSON" | sed 's/\.json$/.md/')"
jq -r '
  "# Pilot Scorecard\n",
  "- Scenario: \(.scenario)\n- Platform status: \(.platform.status)\n- Checks: \(.platform.scenario_checks.passed) passed, \(.platform.scenario_checks.failed) failed\n- Repositories: \(.platform.implementation_repositories)\n- Agent Runs: \(.platform.agent_runs)\n- Context Packs: \(.platform.context_packs)\n- Commits / MRs: \(.platform.commits) / \(.platform.merge_requests)\n- Measured elapsed time: \(.platform.elapsed_ms // "unavailable") ms\n- Trace completeness: \(.platform.trace_completeness)\n- Denied operations: \(.platform.denied_operations)\n- Explicit grant-revocation assertions: \(.platform.explicit_grant_revocation_assertions)\n\n## Not yet measured\n\n- Control run: \(.control_run.status) — \(.control_run.reason)\n- Human effort, clarifications, CI/review iterations, first-pass success, usage and cost: unavailable\n- Go/no-go: \(.go_no_go.status) — \(.go_no_go.reason)\n"' "$OUTPUT_JSON" >"$OUTPUT_MD"

display_elapsed="$elapsed_ms"
[ -n "$display_elapsed" ] || display_elapsed=unavailable
sed "s/Measured elapsed time: unavailable ms/Measured overlapping agent execution window: $display_elapsed ms/" "$OUTPUT_MD" >"$OUTPUT_MD.tmp"
mv "$OUTPUT_MD.tmp" "$OUTPUT_MD"
sed -i '${/^$/d;}' "$OUTPUT_MD"

echo "scorecard: $OUTPUT_JSON"
echo "summary: $OUTPUT_MD"
