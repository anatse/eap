#!/bin/bash
# Red-on-base: base commit of each reference MR + only the MR's test files, run its tests.
export TMPDIR=/home/tolik/.cache/claude-tmp CARGO_TARGET_DIR=/home/tolik/.cache/claude-tmp/target-evk21
W=/home/tolik/worktrees/cab11; L=$TMPDIR/cab11
S=apps/server/src/tests
run() { # name merge crate filter paths...
  n=$1; m=$2; c=$3; f=$4; shift 4
  cd $W && git checkout -qf --detach $m^1 && git clean -fdq -e data
  git checkout $m -- "$@" || { echo "CHECKOUT-FAILED $n" > $L/$n.log; return; }
  echo "base=$(git rev-parse --short HEAD) merge=$m paths=$*" > $L/$n.log
  timeout 1800 cargo test -p $c --no-fail-fast $f >> $L/$n.log 2>&1
  echo "EXIT=$?" >> $L/$n.log
  git checkout -qf $m^1 -- . ; git reset -q; git clean -fdq -e data
}
run mro11 4282acdc8749e30deb69234e6f2b51891dd6ffbb server change_set_from_trace_tests $S/change_set_from_trace_tests.rs $S/mod.rs $S/task_binding_adoption_tests.rs
run mro12 87a0043a18426fa63909fba2bc20a80f3e871bc6 server change_set_from_trace_tests $S/change_set_from_trace_tests.rs $S/task_binding_adoption_tests.rs
run mar41 5dac87cd8e700de5f29aeca282c22bb17fa0fabd server spec_adoption_preview_tests $S/spec_adoption_preview_tests.rs $S/mod.rs $S/agent_runs_tests.rs $S/checks_review_tests.rs $S/routes_tests.rs $S/spec_task_fields_tests.rs
run mar31 2fa10b198ff1eccc513b352a09a9835a0ccc3e95 server managed_recovery_is_human_only $S/agent_tasks_tests.rs
run mar12 1c6d746636589c9ade5ef166481bb3cb14dae482 server managed_profiles_require_controller_proof $S/agent_runs_tests.rs
run mar71 68706174b8a82f821f4e26cda52f61a719d77bcb server external_mcp_tests $S/external_mcp_tests.rs $S/mod.rs $S/model_admission_tests.rs $S/routes_tests.rs
run peb21 a185fe62ed8ffb46352e44aba7671c0620c18f20 server a_merge_is_judged_by_its_resolutions $S/agent_tasks_tests.rs $S/mcp_tools_tests.rs
run peb15 dd8fd28100631817db1facc1730c1a7700b8a984 server publishes_the_push_event $S/mcp_tools_tests.rs
run mar69 8339ca89a17aa1da01ef7b787269fbf5f72ff12a server a_second_invalid_proposal_ends_the_run $S/proposals_tests.rs
