#!/bin/sh
# Applies db/changelogs/ to the dev Postgres via Liquibase's official
# container image (ARCHITECTURE.md §5 chose Liquibase over `sqlx migrate`
# deliberately — see db/changelogs/0001-create-repository-table.sql).
#
# Not automated into `docker compose up`/`podman compose up` on purpose —
# schema migration is a deliberate, separate step from bringing the stack
# up, matching how this would run in a real deploy pipeline (a migration
# job, not baked into service startup).
#
# No local `liquibase` binary is assumed — this runs Liquibase itself via
# its official image, exactly as done manually in P0-4/P0-6. Requires the
# Postgres JDBC driver, since the official image doesn't bundle one; downloads
# it to a cache dir on first run rather than requiring it pre-staged.
#
# Usage: ./scripts/migrate.sh   (idempotent — safe to re-run; Liquibase
# tracks applied changesets and skips what's already run)

set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DRIVER_DIR="${TMPDIR:-/tmp}/liquibase-drivers"
DRIVER_JAR="$DRIVER_DIR/postgresql-42.7.4.jar"
DRIVER_URL="https://repo1.maven.org/maven2/org/postgresql/postgresql/42.7.4/postgresql-42.7.4.jar"

mkdir -p "$DRIVER_DIR"
if [ ! -f "$DRIVER_JAR" ]; then
  echo "Fetching PostgreSQL JDBC driver (not bundled in the Liquibase image)..."
  curl -sf -o "$DRIVER_JAR" "$DRIVER_URL"
fi

ENGINE="${CONTAINER_ENGINE:-podman}"
if ! command -v "$ENGINE" >/dev/null 2>&1; then
  ENGINE=docker
fi

"$ENGINE" run --rm --network host \
  -v "$SCRIPT_DIR/db/changelogs:/liquibase/changelog:Z" \
  -v "$DRIVER_DIR:/liquibase/lib:Z" \
  docker.io/liquibase/liquibase:latest \
  --changelog-file=0001-create-repository-table.sql \
  --url=jdbc:postgresql://127.0.0.1:5432/platform \
  --username=platform --password=platform \
  update
