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
CONTROL_EVIDENCE_DIR="${3:-}"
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
input_sha256=""
if [ -f "$EVIDENCE_DIR/change.json" ]; then
  input_sha256="$(jq -S -c . "$EVIDENCE_DIR/change.json" | sha256sum | awk '{print $1}')"
fi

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

control_status="unavailable"
control_reason="standard-Git control evidence was not supplied"
control_input_sha256=""
control_elapsed_ms=""
control_repositories=0
control_commits=0
control_merge_requests=0
control_same_input=false
if [ -n "$CONTROL_EVIDENCE_DIR" ] && [ -f "$CONTROL_EVIDENCE_DIR/result.json" ]; then
  control_status="$(jq -r '.status // "unavailable"' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_input_sha256="$(jq -r '.input_sha256 // empty' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_elapsed_ms="$(jq -r '.elapsed_ms // empty' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_repositories="$(jq -r '.repository_count // (.repositories | length) // 0' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_commits="$(jq -r '.commits // 0' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_merge_requests="$(jq -r '.merge_requests // 0' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_same_input="$(jq -r '.same_input // false' "$CONTROL_EVIDENCE_DIR/result.json")"
  control_reason="control evidence was supplied by scenario_standard_git_control.sh"
fi

go_status="not_ready"
go_reason="control run and remaining pilot gates are not yet evidenced"
if [ "$control_status" = "passed" ] && [ "$result_status" = "passed" ] && [ "$control_same_input" = "true" ]; then
  go_status="conditional_go"
  go_reason="platform and standard-Git control passed on the same input; external harness, adversarial release gate, and deployment/recovery evidence remain pilot conditions"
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
  --arg input_sha256 "$input_sha256" \
  --arg control_status "$control_status" --arg control_reason "$control_reason" \
  --arg control_input_sha256 "$control_input_sha256" --arg control_elapsed_ms "$control_elapsed_ms" \
  --argjson control_repositories "$control_repositories" --argjson control_commits "$control_commits" \
  --argjson control_merge_requests "$control_merge_requests" --argjson control_same_input "$control_same_input" \
  --arg go_status "$go_status" --arg go_reason "$go_reason" \
  '{schema_version:1,generated_at:$generated_at,scenario:$scenario,input_sha256:$input_sha256,platform:{status:$status,system_id:$system_id,spec_change_id:$spec_change_id,implementation_repositories:$repository_count,agent_runs:$run_count,context_packs:$context_pack_count,commits:$commit_count,merge_requests:$mr_count,scenario_checks:{passed:$passed,failed:$failed},agent_execution_window_ms:$elapsed_ms,trace_completeness:$trace_complete,denied_operations:$denied_operation_count,explicit_grant_revocation_assertions:$explicit_revocation_count,human_effort:"unavailable",clarifications:"unavailable",ci_review_iterations:"unavailable",first_pass_success:"unavailable",usage:"unavailable",cost:"unavailable"},control_run:{status:$control_status,reason:$control_reason,input_sha256:$control_input_sha256,same_input:$control_same_input,elapsed_ms:($control_elapsed_ms|if . == "" then null else tonumber end),repositories:$control_repositories,commits:$control_commits,merge_requests:$control_merge_requests,agent_runs:0,context_packs:0},go_no_go:{status:$go_status,reason:$go_reason}}' \
  >"$OUTPUT_JSON"

OUTPUT_MD="$(printf '%s\n' "$OUTPUT_JSON" | sed 's/\.json$/.md/')"
jq -r '
  "# Pilot Scorecard\n",
  "- Scenario: \(.scenario)\n- Same OpenSpec input: \(.input_sha256 // "unavailable")\n- Platform status: \(.platform.status)\n- Checks: \(.platform.scenario_checks.passed) passed, \(.platform.scenario_checks.failed) failed\n- Repositories: \(.platform.implementation_repositories)\n- Agent Runs: \(.platform.agent_runs)\n- Context Packs: \(.platform.context_packs)\n- Commits / MRs: \(.platform.commits) / \(.platform.merge_requests)\n- Trace completeness: \(.platform.trace_completeness)\n- Denied operations: \(.platform.denied_operations)\n- Explicit grant-revocation assertions: \(.platform.explicit_grant_revocation_assertions)\n\n## Control run\n\n- Standard Git: \(.control_run.status) — \(.control_run.reason)\n- Same input: \(.control_run.same_input)\n- Control repositories / commits / MRs: \(.control_run.repositories) / \(.control_run.commits) / \(.control_run.merge_requests)\n- Control elapsed time: \(.control_run.elapsed_ms // "unavailable") ms\n- Human effort, clarifications, CI/review iterations, usage and cost: unavailable\n\n## Decision\n\n- Go/no-go: \(.go_no_go.status) — \(.go_no_go.reason)\n"' "$OUTPUT_JSON" >"$OUTPUT_MD"

display_elapsed="$elapsed_ms"
[ -n "$display_elapsed" ] || display_elapsed=unavailable
sed "s/Measured elapsed time: unavailable ms/Measured overlapping agent execution window: $display_elapsed ms/" "$OUTPUT_MD" >"$OUTPUT_MD.tmp"
mv "$OUTPUT_MD.tmp" "$OUTPUT_MD"
sed -i '${/^$/d;}' "$OUTPUT_MD"

echo "scorecard: $OUTPUT_JSON"
echo "summary: $OUTPUT_MD"
