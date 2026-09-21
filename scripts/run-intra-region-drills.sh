#!/bin/sh
set -eu

# One regular entry point for intra-region-redundancy drills 2.1-2.3.
# Every drill is required; failures are collected and reported together.

ROOT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
STAMP=$(date -u +%Y%m%d-%H%M%S)
ARTIFACT_DIR=${INTRA_REGION_DRILLS_ARTIFACT_DIR:-"$ROOT_DIR/demo/evidence/intra-region-drills-$STAMP"}
mkdir -p "$ARTIFACT_DIR"

commit_sha=$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || printf 'unknown')
started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
started_epoch=$(date +%s)
overall_status=passed

cat >"$ARTIFACT_DIR/manifest.env" <<EOF
suite=intra-region-redundancy
drills=postgres-failover,git-replica-failover,stale-dependency-start
commit_sha=$commit_sha
started_at=$started_at
EOF

run_drill() {
    name=$1
    script=$2
    artifact_var=$3
    drill_dir="$ARTIFACT_DIR/$name"
    mkdir -p "$drill_dir"

    if [ ! -x "$script" ]; then
        printf '%s\n' "missing executable drill: $script" >"$drill_dir/runner.log"
        printf '%s=failed\n' "$name" >>"$ARTIFACT_DIR/manifest.env"
        overall_status=failed
        return 0
    fi

    set +e
    env "$artifact_var=$drill_dir" \
        CARGO_TERM_COLOR=${CARGO_TERM_COLOR:-never} \
        "$script" >"$drill_dir/runner.log" 2>&1
    drill_status=$?
    set -e

    if [ "$drill_status" -eq 0 ]; then
        printf '%s=passed\n' "$name" >>"$ARTIFACT_DIR/manifest.env"
    else
        printf '%s=failed\n' "$name" >>"$ARTIFACT_DIR/manifest.env"
        overall_status=failed
    fi
}

run_drill postgres "$ROOT_DIR/scripts/drill-postgres-failover.sh" POSTGRES_FAILOVER_DRILL_ARTIFACT_DIR
run_drill git "$ROOT_DIR/scripts/drill-git-replica-failover.sh" GIT_REPLICA_DRILL_ARTIFACT_DIR
run_drill stale "$ROOT_DIR/scripts/drill-stale-dependency-start.sh" STALE_START_DRILL_ARTIFACT_DIR

finished_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
finished_epoch=$(date +%s)
elapsed_seconds=$((finished_epoch - started_epoch))
printf 'finished_at=%s\nelapsed_seconds=%s\nstatus=%s\n' \
    "$finished_at" "$elapsed_seconds" "$overall_status" >>"$ARTIFACT_DIR/manifest.env"

printf '{"schema_version":1,"suite":"intra-region-redundancy","status":"%s","commit_sha":"%s","started_at":"%s","finished_at":"%s","elapsed_seconds":%s,"drills":{"postgres":"%s","git":"%s","stale":"%s"},"evidence":{"manifest":"manifest.env","directory":"."}}\n' \
    "$overall_status" "$commit_sha" "$started_at" "$finished_at" "$elapsed_seconds" \
    "$(grep '^postgres=' "$ARTIFACT_DIR/manifest.env" | cut -d= -f2)" \
    "$(grep '^git=' "$ARTIFACT_DIR/manifest.env" | cut -d= -f2)" \
    "$(grep '^stale=' "$ARTIFACT_DIR/manifest.env" | cut -d= -f2)" \
    >"$ARTIFACT_DIR/result.json"

if [ "$overall_status" != "passed" ]; then
    printf '%s\n' "Intra-region drill suite failed; evidence: $ARTIFACT_DIR" >&2
    exit 1
fi

printf '%s\n' "Intra-region drill suite passed; evidence: $ARTIFACT_DIR"
