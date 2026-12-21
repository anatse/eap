#!/bin/sh
set -eu

LIQUIBASE_URL=${LIQUIBASE_URL:-jdbc:postgresql://127.0.0.1:5432/postgres}
LIQUIBASE_USERNAME=${LIQUIBASE_USERNAME:-validation}
LIQUIBASE_PASSWORD=${LIQUIBASE_PASSWORD:-}
CHANGELOG=db/changelogs/changelog-master.xml

liquibase --changelog-file="$CHANGELOG" --url="$LIQUIBASE_URL" \
  --username="$LIQUIBASE_USERNAME" --password="$LIQUIBASE_PASSWORD" update

result=$(liquibase --changelog-file="$CHANGELOG" --url="$LIQUIBASE_URL" \
  --username="$LIQUIBASE_USERNAME" --password="$LIQUIBASE_PASSWORD" \
  execute-sql --sql="SELECT to_regclass('public.repository_change_check_projection'), to_regclass('public.spec_change_snapshot_source'), EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'spec_change_snapshot' AND column_name = 'sources_pinned')")
printf '%s\n' "$result" | grep -q repository_change_check_projection
printf '%s\n' "$result" | grep -q spec_change_snapshot_source
printf '%s\n' "$result" | grep -q true
