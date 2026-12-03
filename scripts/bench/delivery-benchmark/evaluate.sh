#!/bin/bash
# Success evaluation for one A/B run (context-ab-eval 3.2, REQ-CAB-003).
#
#   evaluate.sh <manifest.json>
#
# Moved from openspec/changes/context-ab-eval/evidence/3.2-evaluate.sh by delivery-benchmark task 1.1 (DBM-D7); that
# copy stays as the record of the closed change.
#
# The manifest is the ONLY input and is written by the runner (3.1) from the platform's own record of the run:
#   {"run_id": "<agent run uuid>", "task": "<code from 1.1-sample.md>", "result_sha": "<commit the run produced>"}
# The result sha is never an argument, so the tests cannot be pointed at another run's result by hand; the verdict file
# repeats run_id, task and result_sha so a mismatch is visible afterwards.
#
# Method: a checkout of result_sha, the reference MR's test files laid over it (git checkout <merge> -- <files>),
# then the tests that were red on the base commit (1.1-sample.md, "fail-to-pass") run by name. Success = every one of
# them passes. A build failure, a missing test or a failing test is a failure; a setup problem is "error", not a failure.
#
# Environment: W = a spare git worktree of the repository (it is checked out and cleaned here),
#              OUT = directory for <run_id>.verdict.json and <run_id>.log (default: next to the manifest).
set -u
export TMPDIR=${TMPDIR:-/home/developer/.cache/claude-tmp}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$TMPDIR/target-evk21}
S=apps/server/src/tests

# code|merge of the reference MR|crate|test files taken from the merge|fail-to-pass tests, module::name (space separated);
# the module is part of the key because the same test name exists in more than one module
task_row() {
  case "$1" in
  mar12) echo "1c6d746636589c9ade5ef166481bb3cb14dae482|server|$S/agent_runs_tests.rs|agent_runs_tests::managed_profiles_require_controller_proof_and_keep_identity_across_runs" ;;
  peb21) echo "a185fe62ed8ffb46352e44aba7671c0620c18f20|server|$S/agent_tasks_tests.rs $S/mcp_tools_tests.rs|agent_tasks_tests::a_merge_is_judged_by_its_resolutions_and_traced_with_its_second_parent" ;;
  mar31) echo "2fa10b198ff1eccc513b352a09a9835a0ccc3e95|server|$S/agent_tasks_tests.rs|agent_tasks_tests::managed_recovery_is_human_only_idempotent_and_waits_for_controller_confirmation" ;;
  mro12) echo "87a0043a18426fa63909fba2bc20a80f3e871bc6|server|$S/change_set_from_trace_tests.rs $S/task_binding_adoption_tests.rs|change_set_from_trace_tests::the_mcp_tool_reads_the_set_the_rest_route_reads_ready_and_blocked change_set_from_trace_tests::the_mcp_tool_names_a_change_the_system_does_not_have change_set_from_trace_tests::a_caller_who_cannot_read_a_repository_gets_the_set_without_it_and_the_omission_counted" ;;
  mar41) echo "5dac87cd8e700de5f29aeca282c22bb17fa0fabd|server|$S/spec_adoption_preview_tests.rs $S/mod.rs $S/agent_runs_tests.rs $S/checks_review_tests.rs $S/routes_tests.rs $S/spec_task_fields_tests.rs|spec_adoption_preview_tests::the_preview_lists_identity_dag_diff_and_blockers spec_adoption_preview_tests::the_preview_and_the_apply_refuse_a_source_that_disagrees_with_the_pinned_commit spec_adoption_preview_tests::the_apply_refuses_a_pin_that_is_not_the_current_approved_commit spec_adoption_preview_tests::a_deleted_proposal_branch_does_not_block_adoption spec_adoption_preview_tests::a_branch_moved_after_merge_adopts_the_approved_contents_not_the_new_edit" ;;
  mar71) echo "68706174b8a82f821f4e26cda52f61a719d77bcb|server|$S/external_mcp_tests.rs $S/mod.rs $S/model_admission_tests.rs $S/routes_tests.rs|external_mcp_tests::org_mcp_connection_probe_pins_real_paginated_tools_and_keeps_policy_explicit" ;;
  peb15) echo "dd8fd28100631817db1facc1730c1a7700b8a984|server|$S/mcp_tools_tests.rs|mcp_tools_tests::mcp_propose_file_change_publishes_the_push_event_so_the_new_head_gets_its_checks" ;;
  mar69) echo "8339ca89a17aa1da01ef7b787269fbf5f72ff12a|server|$S/proposals_tests.rs|proposals_tests::a_second_invalid_proposal_ends_the_run_as_proposal_invalid_with_no_merge_request_and_no_template" ;;
  *) return 1 ;;
  esac
}

manifest=${1:?usage: evaluate.sh <manifest.json>}
W=${W:?W must name a spare worktree}
OUT=${OUT:-$(dirname "$manifest")}
read -r run_id task sha < <(python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); print(m["run_id"], m["task"], m["result_sha"])' "$manifest") \
  || { echo "bad manifest" >&2; exit 2; }
log=$OUT/$run_id.log; verdict=$OUT/$run_id.verdict.json
: > "$log"

finish() { # verdict reason [passed...] -- written once, the exit code mirrors the verdict
  v=$1; reason=$2; shift 2
  python3 -I - "$v" "$reason" "$run_id" "$task" "$sha" "${base:-}" "$verdict" "$@" <<'PY'
import json, sys
v, reason, run, task, sha, base, out, *passed = sys.argv[1:]
json.dump({"run_id": run, "task": task, "result_sha": sha, "base": base, "verdict": v, "reason": reason, "passed": passed}, open(out, "w"), indent=1)
PY
  echo "$v: $reason"; [ "$v" = success ] && exit 0 || { [ "$v" = fail ] && exit 1 || exit 2; }
}

row=$(task_row "$task") || finish error "unknown task code $task"
IFS='|' read -r merge crate paths tests <<< "$row"
base=$(git -C "$W" rev-parse "$merge^1" 2>/dev/null) || finish error "reference merge $merge not found in $W"
git -C "$W" rev-parse --verify -q "$sha^{commit}" >/dev/null || finish error "result commit $sha not found in $W"
# The result must be work on this task's base: a commit that does not descend from it belongs to another task.
git -C "$W" merge-base --is-ancestor "$base" "$sha" || finish error "result $sha does not descend from the base $base of task $task"
# A strict descendant of the reference merge already contains the reference solution: it is a later master commit, not this run's work.
if [ "$(git -C "$W" rev-parse "$sha^{commit}")" != "$merge" ] && git -C "$W" merge-base --is-ancestor "$merge" "$sha"; then
  finish error "result $sha already contains the reference merge $merge; it cannot be the work of a run on the base"
fi
cd "$W" && git checkout -qf --detach "$sha" && git clean -fdq -e data || finish error "cannot check out $sha"
# shellcheck disable=SC2086
git checkout "$merge" -- $paths >> "$log" 2>&1 || finish error "cannot lay the reference tests over $sha"
filters=(); for t in $tests; do filters+=("${t##*::}"); done
timeout 2400 cargo test -p "$crate" --no-fail-fast -- "${filters[@]}" >> "$log" 2>&1
code=$?
git checkout -qf "$sha" -- . ; git reset -q; git clean -fdq -e data

if grep -qE '^error(\[E[0-9]+\])?: could not compile|^error\[E[0-9]+\]' "$log"; then
  finish fail "the build failed with the reference tests laid over the result (see $log)"
fi
passed=(); missing=()
for t in $tests; do
  mod=${t%%::*}; name=${t##*::}
  if grep -qE "^test tests::${mod}(::[a-z0-9_]+)*::${name} \.\.\. ok$" "$log"; then passed+=("$t"); else missing+=("$t"); fi
done
if [ ${#missing[@]} -gt 0 ]; then
  finish fail "not passing: ${missing[*]} (cargo exit $code)" "${passed[@]}"
fi
finish success "all ${#passed[@]} red-on-base tests pass" "${passed[@]}"
