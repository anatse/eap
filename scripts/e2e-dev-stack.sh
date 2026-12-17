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
# Infrastructure failures are reported as INFRA_* markers with the failing
# step's own log tail, so a Job that never reached the tests is diagnosable
# as infrastructure failure -- separately from the test outcome, and
# separately from the platform's own log-truncation window.
set -eu
export PATH=/opt/liquibase:/opt/keycloak/bin:/usr/local/cargo/bin:/usr/local/bin:$PATH
export JAVA_HOME=${JAVA_HOME:-/opt/java}
cd /tmp/workspace

LOGDIR=/tmp/e2e-logs
mkdir -p "$LOGDIR" /tmp/e2e-blobs /tmp/e2e-repos /tmp/e2e-home
export HOME=/tmp/e2e-home
SERVER_PID=""
KEYCLOAK_PID=""

cleanup() {
    for pid in $SERVER_PID $KEYCLOAK_PID; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT INT TERM

# run_step NAME LOGFILE CMD... : run one stack step with its own log; on
# failure print the step's log tail (the platform log window may have cut
# the middle) and exit with an INFRA_FAILURE marker.
run_step() {
    name=$1; logfile=$2; shift 2
    echo "E2E_STACK component=$name status=started"
    if ! "$@" >"$logfile" 2>&1; then
        status=$?
        echo "INFRA_FAILURE component=$name reason=step_failed_exit_$status log_tail_follows" >&2
        tail -40 "$logfile" >&2 || true
        exit $status
    fi
    echo "E2E_STACK component=$name status=done"
}

echo "E2E_STACK status=started"

# --- 1. Keycloak -----------------------------------------------------------
kc.sh start-dev --http-port=8081 --http-enabled=true --hostname-strict=false --import-realm >"$LOGDIR/keycloak.log" 2>&1 &
KEYCLOAK_PID=$!
deadline=$(($(date +%s) + 180))
until wget -q -O /dev/null http://127.0.0.1:8081/realms/platform; do
    if ! kill -0 "$KEYCLOAK_PID" 2>/dev/null; then
        echo "INFRA_FAILURE component=keycloak reason=keycloak_exited_before_serving_the_realm log_tail_follows" >&2
        tail -40 "$LOGDIR/keycloak.log" >&2 || true
        exit 71
    fi
    [ "$(date +%s)" -lt "$deadline" ] || { echo "INFRA_FAILURE component=keycloak reason=realm_not_ready_within_180s log_tail_follows" >&2; tail -40 "$LOGDIR/keycloak.log" >&2 || true; exit 71; }
    sleep 2
done
echo "E2E_STACK component=keycloak status=ready"

# --- 2. Database schema (Liquibase, the project's own changelogs) ----------
run_step database "$LOGDIR/liquibase.log" liquibase --headless=true \
    --changelog-file=db/changelogs/changelog-master.xml \
    --url=jdbc:postgresql://127.0.0.1:5432/postgres \
    --username=validation --password='' \
    --log-level=WARN update

# --- 3. The candidate server, built from this exact SHA --------------------
run_step server-build "$LOGDIR/cargo-build.log" cargo build --locked -p server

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
# No embedding model bundle in the sandbox: the intelligence layer is off,
# exactly like the dev stand's own default (this does not touch the tested
# product-process paths; the server's startup model warm-up is gated on it).
export APP_INTELLIGENCE_ENABLED=false
# The profile's CARGO_BUILD_TARGET may add a target triple directory
# (x86_64-unknown-linux-gnu) in front of debug/: resolve the built binary.
SERVER_BIN=target/debug/server
[ -x "$SERVER_BIN" ] || SERVER_BIN=$(ls target/*/debug/server 2>/dev/null | head -1)
[ -n "$SERVER_BIN" ] && [ -x "$SERVER_BIN" ] || { echo "INFRA_FAILURE component=server reason=server_binary_not_found log_tail_follows" >&2; exit 72; }
"$SERVER_BIN" >"$LOGDIR/server.log" 2>&1 &
SERVER_PID=$!
deadline=$(($(date +%s) + 180))
# The readiness check asks the real health endpoint: GNU Wget2 (in the
# -gnu image) exits 8 on a 4xx/5xx, and the bare root path answers 404.
until wget --no-check-certificate -q -O /dev/null https://127.0.0.1:8080/healthz 2>/dev/null; do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        echo "INFRA_FAILURE component=server reason=server_exited_before_serving log_tail_follows" >&2
        tail -6 "$LOGDIR/server.log" >&2 || true
        exit 72
    fi
    [ "$(date +%s)" -lt "$deadline" ] || { echo "INFRA_FAILURE component=server reason=not_ready_within_180s log_tail_follows" >&2; tail -6 "$LOGDIR/server.log" >&2 || true; exit 72; }
    sleep 2
done
echo "E2E_STACK component=server status=ready"

# --- 4. The browser E2E check itself (the declared command's own contract) -
# The image's musl OpenSSL has no /musl/ssl/openssl.cnf; Vite's dev-server
# certificate generation (`openssl req ...`) only needs a readable config.
export OPENSSL_CONF=/dev/null
cd web
npm ci --no-audit --no-fund >"$LOGDIR/npm-ci.log" 2>&1 || { echo "INFRA_FAILURE component=npm-ci reason=npm_ci_failed log_tail_follows" >&2; tail -40 "$LOGDIR/npm-ci.log" >&2 || true; exit 73; }
npx playwright install chromium >>"$LOGDIR/playwright-install.log" 2>&1 || { echo "INFRA_FAILURE component=playwright-install reason=install_failed log_tail_follows" >&2; tail -40 "$LOGDIR/playwright-install.log" >&2 || true; exit 73; }
if ! npx playwright test e2e/product_process_executions.spec.ts --project=chromium >"$LOGDIR/playwright-test.log" 2>&1; then
    echo "E2E_TEST_FAILURE log_tail_follows" >&2
    tail -40 "$LOGDIR/playwright-test.log" >&2 || true
    exit 1
fi
