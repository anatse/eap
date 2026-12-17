#!/bin/sh
# e2e-dev-stack: the self-contained execution environment for browser E2E
# checks (e.g. `web-product-process-phase-result`) inside one validation Job.
#
# Contract (the checks themselves stay untouched): a real dev stack on
# localhost -- Keycloak (:8081, realm `platform`, baked realm import),
# PostgreSQL (:5432, the platform's own `postgres-vector` service), the real
# candidate `apps/server` (:8080, TLS, built from this exact SHA) and the
# Vite dev server (started by Playwright's own `webServer`). Everything dies
# with the Job pod: there is nothing to clean up outside it.
#
# Environment assignment is declarative: the task declares its
# `image:` (REQ-RBT-003), the platform resolves it within the operator
# allowlist, and only tasks that declare this image get this stack -- ordinary
# Rust validation Jobs are untouched.
#
# Infrastructure failures are reported as INFRA_* markers so a Job that never
# reached the tests is diagnosable as infrastructure failure, not test
# failure (the accepted shape of the same distinction
# `acceptance_verdict` already draws for compile errors).
set -eu
export PATH=/opt/liquibase:/opt/keycloak/bin:/usr/local/cargo/bin:/usr/local/bin:$PATH
export JAVA_HOME=${JAVA_HOME:-/opt/java}
cd /tmp/workspace

cleanup() {
    for pid in $SERVER_PID $KEYCLOAK_PID; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT INT TERM

echo "E2E_STACK status=started"
mkdir -p /tmp/e2e-blobs /tmp/e2e-repos /tmp/e2e-home
export HOME=/tmp/e2e-home

# --- 1. Keycloak -----------------------------------------------------------
# start-dev imports the baked realm (`platform`) at boot; the export carries
# the demo user and the platform-web/platform-server clients the e2e suite
# and the server's own JWKS/admin paths expect.
kc.sh start-dev --http-port=8081 --http-enabled=true --hostname-strict=false --import-realm >/tmp/keycloak.log 2>&1 &
KEYCLOAK_PID=$!
deadline=$(($(date +%s) + 180))
until wget -q -O /dev/null http://127.0.0.1:8081/realms/platform; do
    if ! kill -0 "$KEYCLOAK_PID" 2>/dev/null; then
        echo "INFRA_FAILURE component=keycloak reason=keycloak_exited_before_serving_the_realm" >&2
        tail -50 /tmp/keycloak.log >&2 || true
        exit 71
    fi
    [ "$(date +%s)" -lt "$deadline" ] || { echo "INFRA_FAILURE component=keycloak reason=realm_not_ready_within_180s" >&2; tail -50 /tmp/keycloak.log >&2 || true; exit 71; }
    sleep 2
done
echo "E2E_STACK component=keycloak status=ready"

# --- 2. Database schema (Liquibase, the project's own changelogs) ----------
liquibase --headless=true \
    --changelog-file=db/changelogs/changelog-master.xml \
    --url=jdbc:postgresql://127.0.0.1:5432/postgres \
    --username=validation --password='' \
    --log-level=WARN update
echo "E2E_STACK component=database status=migrated"

# --- 3. The candidate server, built from this exact SHA --------------------
cargo build --locked -p server
export APP_BIND_ADDR=127.0.0.1:8080
export APP_SSH_BIND_ADDR=127.0.0.1:2233
export APP_DATABASE_URL=postgres://validation@127.0.0.1:5432/postgres
export APP_KAFKA_BROKERS=127.0.0.1:9092
export APP_KEYCLOAK_JWKS_URL=http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs
export APP_KEYCLOAK_BASE_URL=http://127.0.0.1:8081
export APP_KEYCLOAK_REALM=platform
export APP_KEYCLOAK_EXPECTED_AUDIENCE=platform-api
export APP_KEYCLOAK_ADMIN_CLIENT_ID=platform-server
export APP_KEYCLOAK_ADMIN_CLIENT_SECRET=platform-server-secret
export APP_BLOB_STORE_BACKEND=fs
export APP_BLOB_STORE_FS_ROOT=/tmp/e2e-blobs
export APP_REPO_ROOT=/tmp/e2e-repos
export APP_GIT_CLONE_BASE_URL=http://127.0.0.1:8080
export APP_TLS_ENABLED=true
./target/debug/server >/tmp/server.log 2>&1 &
SERVER_PID=$!
deadline=$(($(date +%s) + 180))
until wget --no-check-certificate -q -O /dev/null --server-response https://127.0.0.1:8080/ 2>/dev/null; do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        echo "INFRA_FAILURE component=server reason=server_exited_before_serving" >&2
        tail -50 /tmp/server.log >&2 || true
        exit 72
    fi
    [ "$(date +%s)" -lt "$deadline" ] || { echo "INFRA_FAILURE component=server reason=not_ready_within_180s" >&2; tail -50 /tmp/server.log >&2 || true; exit 72; }
    sleep 2
done
echo "E2E_STACK component=server status=ready"

# --- 4. The browser E2E check itself (the declared command's own contract) -
cd web
npm ci --no-audit --no-fund
npx playwright install chromium
npx playwright test e2e/product_process_executions.spec.ts --project=chromium
