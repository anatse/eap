#!/bin/sh
# Runs every demo/scenario_*.sh against the (already-up) demo stand in
# sequence, and reports one consolidated PASS/FAIL summary -- the "does
# the whole system actually work, checked live, not just cargo test"
# gate this repo's own discipline asks for before calling a phase done.
#
# Usage:
#   ./demo/run-demo.sh up
#   ./demo/run-all-scenarios.sh
#   ./demo/run-demo.sh down

set -u

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"

TOTAL_PASS=0
TOTAL_FAIL=0
FAILED_SCENARIOS=""

# Explicit order, not glob order: scenario.sh (the foundational admin
# journey) first, so a broken basic path fails fast instead of burning
# time on nine other scenarios likely to fail for the same root cause;
# everything else roughly in the order its own phase/task landed.
SCENARIOS="
scenario.sh
scenario_mr.sh
scenario_reviews.sh
scenario_indexer.sh
scenario_check_runs.sh
scenario_merge_gate.sh
scenario_task_reference.sh
scenario_orgs_and_webhooks.sh
scenario_ssh.sh
scenario_jenkins.sh
scenario_argocd.sh
scenario_agent_gateway.sh
"

for name in $SCENARIOS; do
  script="$DEMO_DIR/$name"
  echo "############################################################"
  echo "## $name"
  echo "############################################################"
  if "$script"; then
    TOTAL_PASS=$((TOTAL_PASS + 1))
  else
    TOTAL_FAIL=$((TOTAL_FAIL + 1))
    FAILED_SCENARIOS="$FAILED_SCENARIOS $name"
  fi
  echo
done

echo "############################################################"
echo "## overall: $TOTAL_PASS scenario(s) passed, $TOTAL_FAIL failed"
if [ -n "$FAILED_SCENARIOS" ]; then
  echo "## failed: $FAILED_SCENARIOS"
fi
echo "############################################################"

[ "$TOTAL_FAIL" -eq 0 ]
