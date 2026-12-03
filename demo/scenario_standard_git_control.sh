#!/bin/sh
# Reproducible control run for the same OpenSpec input used by the platform
# pilot. This intentionally uses ordinary local Git repositories only: there
# are no Agent Runs, grants, Context Packs, semantic retrieval calls, or
# platform Merge Requests in this control path.

set -eu

if [ "$#" -lt 1 ]; then
  echo "usage: $0 PLATFORM_EVIDENCE_DIR [CONTROL_EVIDENCE_DIR]" >&2
  exit 2
fi

PLATFORM_EVIDENCE_DIR="$1"
ARTIFACT_DIR="${2:-$PLATFORM_EVIDENCE_DIR/control-standard-git}"
INPUT_FILE="$PLATFORM_EVIDENCE_DIR/change.json"
[ -f "$INPUT_FILE" ] || { echo "missing platform change input: $INPUT_FILE" >&2; exit 1; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT
mkdir -p "$ARTIFACT_DIR"

INPUT_SHA="$(jq -S -c . "$INPUT_FILE" | sha256sum | awk '{print $1}')"
START_MS="$(date +%s%3N)"
PASS=0

pass() { PASS=$((PASS + 1)); echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }

jq -S . "$INPUT_FILE" >"$ARTIFACT_DIR/control-input.json"
CONTROL_INPUT_SHA="$(jq -S -c . "$ARTIFACT_DIR/control-input.json" | sha256sum | awk '{print $1}')"

[ "$(jq -r '.slug' "$INPUT_FILE")" = "coordinate-three-services" ] || \
  fail "control input is not the selected three-service change"
pass "the control uses the selected OpenSpec change input"

REPOSITORIES='[]'
n=1
while [ "$n" -le 3 ]; do
  repo="$WORKDIR/service-$n"
  git init -q -b main "$repo"
  git -C "$repo" config user.email "control@example.com"
  git -C "$repo" config user.name "Standard Git Control"
  printf 'service-%s baseline\n' "$n" >"$repo/SERVICE.md"
  git -C "$repo" add SERVICE.md
  git -C "$repo" commit -q -m "baseline service $n"
  baseline_sha="$(git -C "$repo" rev-parse HEAD)"

  # The same contract change is applied sequentially by a conventional Git
  # operator. No pre-authored platform solution is used; this is the control
  # operation performed against each independent repository.
  jq -n --arg n "$n" --arg req "REQ-REL-MULTI-001" \
    '{service:($n|tonumber),requirement:$req,release_contract:{version:1,source:"control-run"}}' \
    >"$repo/release-contract.json"
  git -C "$repo" add release-contract.json
  git -C "$repo" commit -q -m "implement release contract for service $n"
  commit_sha="$(git -C "$repo" rev-parse HEAD)"
  git -C "$repo" show --quiet --format='%H %s' HEAD >"$ARTIFACT_DIR/service-$n-commit.txt"
  REPOSITORIES="$(jq -c --arg name "service-$n" --arg baseline "$baseline_sha" --arg commit "$commit_sha" \
    '. + [{name:$name,baseline_sha:$baseline,commit_sha:$commit,merge_requests:0,agent_runs:0,context_packs:0}]' \
    <<EOF
$REPOSITORIES
EOF
)"
  pass "standard Git service $n has a baseline and a contract commit"
  n=$((n + 1))
done

END_MS="$(date +%s%3N)"
ELAPSED_MS=$((END_MS - START_MS))

jq -n \
  --arg generated_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg scenario "standard-git-control" \
  --arg status "passed" \
  --arg input_sha "$INPUT_SHA" \
  --arg control_input_sha "$CONTROL_INPUT_SHA" \
  --argjson repositories "$REPOSITORIES" \
  --argjson passed "$PASS" \
  --argjson elapsed_ms "$ELAPSED_MS" \
  '{schema_version:1,generated_at:$generated_at,scenario:$scenario,status:$status,input_sha256:$input_sha,control_input_sha256:$control_input_sha,same_input:($input_sha == $control_input_sha),repositories:$repositories,repository_count:($repositories|length),commits:($repositories|length),merge_requests:0,agent_runs:0,context_packs:0,trace_completeness:false,scenario_checks:{passed:$passed,failed:0},elapsed_ms:$elapsed_ms,human_effort:"unavailable",clarifications:"unavailable",ci_review_iterations:"unavailable",usage:"unavailable",cost:"unavailable"}' \
  >"$ARTIFACT_DIR/result.json"

jq -n \
  --arg generated_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg input_sha "$INPUT_SHA" \
  --arg control_input_sha "$CONTROL_INPUT_SHA" \
  --argjson start_ms "$START_MS" --argjson end_ms "$END_MS" \
  '{schema_version:1,generated_at:$generated_at,mode:"ordinary-git",input_sha256:$input_sha,control_input_sha256:$control_input_sha,same_input:($input_sha == $control_input_sha),start_ms:$start_ms,end_ms:$end_ms,elapsed_ms:($end_ms-$start_ms),human_actions:"unavailable",platform_agent_trace:"not applicable",platform_grants:"not applicable",platform_context_packs:"not applicable",platform_merge_gate:"not applicable"}' \
  >"$ARTIFACT_DIR/manifest.json"

echo "control run: $ARTIFACT_DIR/result.json"
echo "checks: $PASS passed"
