#!/bin/sh
# Runs the verification command declared in an OpenSpec requirement's own
# `<!-- verify: context=...; command=... -->` scenario annotation, and posts
# the real result as a check run -- the same shape a real external CI system
# is meant to report through (`apps/server/src/spec_traceability.rs`'s own
# module doc: "The result is a normal check run... reported... with no new
# gate protocol"). The platform's own spec-traceability trigger only ever
# *reads* whether such a check run already exists for the commit being
# checked; nothing in the platform ever runs the command itself. Without a
# real external CI wired up to this context, `state` stays "missing" forever
# -- not a bug, just an operational gap this script closes for dogfood,
# where there is no such CI.
#
# Usage: ./scripts/verify_spec_requirement_scenarios.sh <repo_id> <sha> [context] [command]
#   context/command default to REQ-AGENT-SDD-006's own declared scenario
#   (openspec/specs/agent-native-sdd/spec.md) -- the only one this repo's
#   specs currently declare.
#
# Run this after every push to a branch you want spec/traceability to
# actually pass for (its own default branch, and any branch with an open
# MR) -- there is no automatic trigger for it yet; a real follow-up would
# wire this into a git hook or a scheduled job.

set -eu

REPO_ID="${1:?usage: $0 <repo_id> <sha> [context] [command]}"
SHA="${2:?usage: $0 <repo_id> <sha> [context] [command]}"
CONTEXT="${3:-ci/spec-requirement-search}"
COMMAND="${4:-cargo test --locked -p server}"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
GIT_PAT="${GIT_PAT:?set GIT_PAT to a real git-scoped PAT with Admin on this repo}"

CURL_INSECURE=""
case "$BASE" in https://*) CURL_INSECURE="-k" ;; esac

echo "Running: $COMMAND"
if sh -c "$COMMAND"; then
  CONCLUSION="success"
  echo "PASS: $CONTEXT"
else
  CONCLUSION="failure"
  echo "FAIL: $CONTEXT" >&2
fi

curl -sS $CURL_INSECURE -u "git:$GIT_PAT" -X POST "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H 'Content-Type: application/json' \
  -d "$(printf '{"context":"%s","status":"completed","conclusion":"%s"}' "$CONTEXT" "$CONCLUSION")"
echo
