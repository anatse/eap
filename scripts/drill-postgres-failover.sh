#!/bin/sh
set -eu

# Real CloudNativePG failover drill for intra-region-redundancy 2.1.
# It deliberately deletes the current primary pod while a writer is active,
# then verifies every row acknowledged by the writer through the new primary.

ROOT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
STAMP=$(date -u +%Y%m%d-%H%M%S)
ARTIFACT_DIR=${POSTGRES_FAILOVER_DRILL_ARTIFACT_DIR:-"$ROOT_DIR/demo/evidence/postgres-failover-$STAMP"}
NAMESPACE=${POSTGRES_FAILOVER_NAMESPACE:-platform-dev}
CLUSTER_NAME=${POSTGRES_FAILOVER_CLUSTER:-postgres-ha}
DATABASE_URL=${DATABASE_URL:-postgres://platform:platform@127.0.0.1:6433/platform}
KUBECTL=${KUBECTL:-kubectl}
PSQL=${PSQL:-psql}
FAILOVER_TIMEOUT_SECONDS=${FAILOVER_TIMEOUT_SECONDS:-180}
RUN_ID="drill-$STAMP-$$"
TABLE_SUFFIX=$(printf '%s' "$STAMP" | tr -cd '[:alnum:]_')
TABLE_NAME="${POSTGRES_FAILOVER_TABLE:-intra_region_failover_}${TABLE_SUFFIX}_$$"

mkdir -p "$ARTIFACT_DIR"
commit_sha=$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || printf 'unknown')
started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
started_epoch=$(date +%s)
writer_pid=
status=failed
failure_reason=
primary_before=
primary_after=
acknowledged_rows=0
observed_rows=0
table_created=0

cat >"$ARTIFACT_DIR/manifest.env" <<EOF
drill=postgres-failover
scenario=delete-current-primary-during-write-and-verify-acknowledged-rows
namespace=$NAMESPACE
cluster=$CLUSTER_NAME
database_url=$DATABASE_URL
commit_sha=$commit_sha
started_at=$started_at
EOF

finish() {
    finished_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    finished_epoch=$(date +%s)
    elapsed_seconds=$((finished_epoch - started_epoch))
    {
        printf 'finished_at=%s\n' "$finished_at"
        printf 'elapsed_seconds=%s\n' "$elapsed_seconds"
        printf 'primary_before=%s\n' "$primary_before"
        printf 'primary_after=%s\n' "$primary_after"
        printf 'acknowledged_rows=%s\n' "$acknowledged_rows"
        printf 'observed_rows=%s\n' "$observed_rows"
        printf 'status=%s\n' "$status"
        printf 'failure_reason=%s\n' "${failure_reason:-}"
    } >>"$ARTIFACT_DIR/manifest.env"

    printf '{"schema_version":1,"drill":"postgres-failover","status":"%s","commit_sha":"%s","started_at":"%s","finished_at":"%s","elapsed_seconds":%s,"primary_before":"%s","primary_after":"%s","acknowledged_rows":%s,"observed_rows":%s,"failure_reason":"%s","evidence":{"manifest":"manifest.env","log":"test.log","writer_log":"writer.log"}}\n' \
        "$status" "$commit_sha" "$started_at" "$finished_at" "$elapsed_seconds" \
        "$primary_before" "$primary_after" "$acknowledged_rows" "$observed_rows" "${failure_reason:-}" \
        >"$ARTIFACT_DIR/result.json"

    if [ "$status" = "passed" ]; then
        printf '%s\n' "PostgreSQL failover drill passed; evidence: $ARTIFACT_DIR"
    else
        printf '%s\n' "PostgreSQL failover drill failed; evidence: $ARTIFACT_DIR" >&2
    fi
}

cleanup() {
    if [ -n "$writer_pid" ]; then
        kill "$writer_pid" 2>/dev/null || true
        wait "$writer_pid" 2>/dev/null || true
    fi
    if [ "$table_created" -eq 1 ]; then
        "$PSQL" "$DATABASE_URL" -X -v ON_ERROR_STOP=1 \
            -c "DROP TABLE IF EXISTS $TABLE_NAME;" \
            >>"$ARTIFACT_DIR/test.log" 2>&1 || true
    fi
}
trap 'cleanup; finish' EXIT

fail() {
    failure_reason=$1
    status=failed
    exit 1
}

: >"$ARTIFACT_DIR/test.log"
: >"$ARTIFACT_DIR/writer.log"
: >"$ARTIFACT_DIR/writer-errors.log"

command -v "$KUBECTL" >/dev/null 2>&1 || fail "kubectl is not installed"
command -v "$PSQL" >/dev/null 2>&1 || fail "psql is not installed"

primary_before=$("$KUBECTL" -n "$NAMESPACE" get cluster.postgresql.cnpg.io/"$CLUSTER_NAME" \
    -o jsonpath='{.status.currentPrimary}' 2>>"$ARTIFACT_DIR/test.log" || true)
[ -n "$primary_before" ] || fail "CloudNativePG cluster has no current primary"

DATABASE_URL="$DATABASE_URL" sh "$ROOT_DIR/scripts/check-postgres-quorum.sh" \
    >"$ARTIFACT_DIR/quorum-before.log" 2>&1 || fail "quorum gate failed before failover"

"$PSQL" "$DATABASE_URL" -X -v ON_ERROR_STOP=1 <<SQL >>"$ARTIFACT_DIR/test.log" 2>&1
CREATE TABLE IF NOT EXISTS $TABLE_NAME (
    run_id text NOT NULL,
    sequence integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, sequence)
);
DELETE FROM $TABLE_NAME WHERE run_id = '$RUN_ID';
SQL
table_created=1

writer() {
    sequence=1
    while :; do
        if "$PSQL" "$DATABASE_URL" -X -v ON_ERROR_STOP=1 -Atq \
            -c "INSERT INTO $TABLE_NAME(run_id, sequence) VALUES ('$RUN_ID', $sequence) RETURNING sequence;" \
            >>"$ARTIFACT_DIR/writer.log" 2>>"$ARTIFACT_DIR/writer-errors.log"; then
            sequence=$((sequence + 1))
        fi
        sleep 1
    done
}
writer &
writer_pid=$!

deadline=$(( $(date +%s) + 30 ))
while [ "$(wc -l <"$ARTIFACT_DIR/writer.log")" -lt 3 ]; do
    [ "$(date +%s)" -lt "$deadline" ] || fail "writer did not acknowledge three rows before failover"
    sleep 1
done

acknowledged_rows=$(wc -l <"$ARTIFACT_DIR/writer.log" | tr -d ' ')
# Simulate an abrupt primary loss. A graceful delete honors the CNPG pod's
# 1800-second termination grace period and does not exercise failover.
"$KUBECTL" -n "$NAMESPACE" delete pod "$primary_before" \
    --grace-period=0 --force --wait=false \
    >>"$ARTIFACT_DIR/test.log" 2>&1 || fail "could not delete current primary pod"

deadline=$(( $(date +%s) + FAILOVER_TIMEOUT_SECONDS ))
while :; do
    primary_after=$("$KUBECTL" -n "$NAMESPACE" get cluster.postgresql.cnpg.io/"$CLUSTER_NAME" \
        -o jsonpath='{.status.currentPrimary}' 2>>"$ARTIFACT_DIR/test.log" || true)
    if [ -n "$primary_after" ] && [ "$primary_after" != "$primary_before" ] &&
       "$PSQL" "$DATABASE_URL" -X -v ON_ERROR_STOP=1 -At -c 'SELECT 1' \
           >>"$ARTIFACT_DIR/test.log" 2>&1; then
        break
    fi
    [ "$(date +%s)" -lt "$deadline" ] || fail "new primary did not become writable before timeout"
    sleep 2
done

kill "$writer_pid" 2>/dev/null || true
wait "$writer_pid" 2>/dev/null || true
writer_pid=
acknowledged_rows=$(wc -l <"$ARTIFACT_DIR/writer.log" | tr -d ' ')

observed_rows=$("$PSQL" "$DATABASE_URL" -X -v ON_ERROR_STOP=1 -At \
    -c "SELECT count(*) FROM $TABLE_NAME WHERE run_id = '$RUN_ID';")
[ "$acknowledged_rows" -eq "$observed_rows" ] ||
    fail "acknowledged row count $acknowledged_rows differs from observed row count $observed_rows"

DATABASE_URL="$DATABASE_URL" sh "$ROOT_DIR/scripts/check-postgres-quorum.sh" \
    >"$ARTIFACT_DIR/quorum-after.log" 2>&1 || fail "quorum gate failed after failover"

status=passed
exit 0
