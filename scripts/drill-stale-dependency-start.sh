#!/bin/sh
set -eu

ROOT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
STAMP=$(date -u +%Y%m%d-%H%M%S)
ARTIFACT_DIR=${STALE_START_DRILL_ARTIFACT_DIR:-"$ROOT_DIR/demo/evidence/stale-dependency-start-$STAMP"}
mkdir -p "$ARTIFACT_DIR"

commit_sha=$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || printf 'unknown')
started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
started_epoch=$(date +%s)

cat >"$ARTIFACT_DIR/manifest.env" <<EOF
 drill=stale-dependency-start
 scenario=identity provider unavailable and event bus unavailable during startup
 expected_sequence=use persisted JWKS; construct Kafka producer without broker; retain writes in outbox
 commit_sha=$commit_sha
 started_at=$started_at
EOF

set +e
(
    cd "$ROOT_DIR"
    CARGO_TERM_COLOR=never cargo test -p auth --lib persisted_jwks_state_rejects_a_tampered_payload -- --exact --nocapture
    CARGO_TERM_COLOR=never cargo test -p server --bin server kafka_unavailability_does_not_block_event_producer_startup -- --exact --nocapture
    CARGO_TERM_COLOR=never cargo test -p server --bin server record_push_writes_one_row_per_update_and_leaves_them_unsent -- --exact --nocapture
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

printf '{"schema_version":1,"drill":"stale-dependency-start","status":"%s","commit_sha":"%s","started_at":"%s","finished_at":"%s","elapsed_seconds":%s,"dependencies":{"identity_provider":"persisted_jwks","event_bus":"background_provisioning"},"evidence":{"manifest":"manifest.env","log":"test.log"}}\\n' \\
    "$([ "$test_status" -eq 0 ] && printf passed || printf failed)" \\
    "$commit_sha" "$started_at" "$finished_at" "$elapsed_seconds" \\
    >"$ARTIFACT_DIR/result.json"

if [ "$test_status" -ne 0 ]; then
    printf '%s\\n' "Stale dependency startup drill failed; evidence: $ARTIFACT_DIR" >&2
    exit "$test_status"
fi

printf '%s\\n' "Stale dependency startup drill passed; evidence: $ARTIFACT_DIR"
