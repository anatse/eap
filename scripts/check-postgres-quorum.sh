#!/bin/sh
set -eu

DATABASE_URL=${DATABASE_URL:-postgres://platform:platform@127.0.0.1:5432/platform}
PSQL=${PSQL:-psql}

if ! command -v "$PSQL" >/dev/null 2>&1; then
    printf '%s\n' "POSTGRES_AVAILABILITY=unknown" "reason=psql is not installed" >&2
    exit 2
fi

row=$("$PSQL" "$DATABASE_URL" -X -v ON_ERROR_STOP=1 -At -F '|' -c "
SELECT current_setting('synchronous_commit'),
       coalesce(nullif(current_setting('synchronous_standby_names'), ''), ''),
       count(*) FILTER (
           WHERE state = 'streaming' AND sync_state IN ('sync', 'quorum')
       ),
       count(*) FILTER (WHERE state = 'streaming'),
       CASE WHEN pg_is_in_recovery() THEN 't' ELSE 'f' END,
       CASE WHEN pg_has_role(current_user, 'pg_monitor', 'member') THEN 't' ELSE 'f' END
FROM pg_stat_replication;
") || {
    printf '%s\n' "POSTGRES_AVAILABILITY=unknown" "reason=unable to inspect PostgreSQL" >&2
    exit 2
}

IFS='|' read -r synchronous_commit synchronous_standby_names synchronous_count streaming_count in_recovery monitor_role <<EOF
$row
EOF

if [ "$monitor_role" != "t" ]; then
    printf '%s\n'         "POSTGRES_AVAILABILITY=unknown"         "reason=database role lacks pg_monitor and cannot inspect replication state" >&2
    exit 2
fi

reasons=
case "$synchronous_commit" in
    on|remote_apply) ;;
    *) reasons=${reasons}" synchronous_commit=$synchronous_commit;" ;;
esac

if [ -z "$synchronous_standby_names" ]; then
    reasons=${reasons}" synchronous_standby_names is empty;"
fi
if [ "$synchronous_count" -lt 1 ]; then
    reasons=${reasons}" no synchronous streaming standby;"
fi
if [ "$streaming_count" -lt 1 ]; then
    reasons=${reasons}" no streaming standby;"
fi
if [ "$in_recovery" = "t" ]; then
    reasons=${reasons}" inspected server is a standby;"
fi

if [ -n "$reasons" ]; then
    printf '%s\n'         "POSTGRES_AVAILABILITY=noncompliant"         "reason=single-instance or non-quorum metadata storage;"         "details=$reasons"
    exit 1
fi

printf '%s\n'     "POSTGRES_AVAILABILITY=quorum"     "synchronous_commit=$synchronous_commit"     "synchronous_standby_names=$synchronous_standby_names"     "synchronous_streaming_standbys=$synchronous_count"
