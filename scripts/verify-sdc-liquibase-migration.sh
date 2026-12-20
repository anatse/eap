#!/bin/sh
set -eu

LIQUIBASE_URL=${LIQUIBASE_URL:-jdbc:postgresql://127.0.0.1:5432/platform}
LIQUIBASE_USERNAME=${LIQUIBASE_USERNAME:-platform}
LIQUIBASE_PASSWORD=${LIQUIBASE_PASSWORD:-platform}
CHANGELOG=db/changelogs/changelog-master.xml

liquibase --changelog-file="$CHANGELOG" --url="$LIQUIBASE_URL" \
  --username="$LIQUIBASE_USERNAME" --password="$LIQUIBASE_PASSWORD" update

result=$(liquibase --changelog-file="$CHANGELOG" --url="$LIQUIBASE_URL" \
  --username="$LIQUIBASE_USERNAME" --password="$LIQUIBASE_PASSWORD" \
  execute-sql --sql="SELECT to_regclass('public.repository_change_check_projection')")
printf '%s\n' "$result" | grep -q repository_change_check_projection
