#!/bin/sh
set -eu

ROOT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
STAMP=$(date -u +%Y%m%d-%H%M%S)
ARTIFACT_DIR=${GIT_REPLICA_DRILL_ARTIFACT_DIR:-"$ROOT_DIR/demo/evidence/git-replica-failover-$STAMP"}
mkdir -p "$ARTIFACT_DIR"

commit_sha=$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || printf 'unknown')
started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
started_epoch=$(date +%s)

cat >"$ARTIFACT_DIR/manifest.env" <<EOF
drill=git-replica-failover
scenario=three independent copies, quorum two
expected_sequence=initial push; remove active copy; push through surviving copy; repair removed copy
commit_sha=$commit_sha
started_at=$started_at
EOF

set +e
(
    cd "$ROOT_DIR"
    CARGO_TERM_COLOR=never cargo test -p git --lib quorum_push_confirms_two_copies_and_failover_repairs_the_third -- --exact --nocapture
) >"$ARTIFACT_DIR/test.log" 2>&1
test_status=$?
set -e

finished_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
finished_epoch=$(date +%s)
elapsed_seconds=$((finished_epoch - started_epoch))

cat >>"$ARTIFACT_DIR/manifest.env" <<EOF
finished_at=$finished_at
elapsed_seconds=$elapsed_seconds
test_status=$test_status
EOF

printf '{"schema_version":1,"drill":"git-replica-failover","status":"%s","commit_sha":"%s","started_at":"%s","finished_at":"%s","elapsed_seconds":%s,"copies":3,"quorum":2,"evidence":{"manifest":"manifest.env","log":"test.log"}}\n' \
    "$([ "$test_status" -eq 0 ] && printf passed || printf failed)" \
    "$commit_sha" "$started_at" "$finished_at" "$elapsed_seconds" \
    >"$ARTIFACT_DIR/result.json"

if [ "$test_status" -ne 0 ]; then
    printf '%s\n' "Git replica failover drill failed; evidence: $ARTIFACT_DIR" >&2
    exit "$test_status"
fi

printf '%s\n' "Git replica failover drill passed; evidence: $ARTIFACT_DIR"
