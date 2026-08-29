#!/bin/sh
# Boots the demo stand (demo/docker-compose.yml), runs the same one-time
# init steps the real dev stack needs (schema migration, Vault transit
# init, MinIO bucket init), then builds and starts the *real* `server`
# binary against it -- this is "run server and check scenarios you
# implemented before" against a genuinely running application, not the
# Rust test harness's own testcontainers-managed infra.
#
# Usage:
#   ./demo/run-demo.sh up      # start infra + migrations/init, build+start the server
#   ./demo/run-demo.sh down    # stop the server and tear down the infra stand
#
# Server logs: demo/server.log · Server PID: demo/server.pid
# Repo data lives under demo/data/repos (separate from the root ./data/,
# so this never touches the non-demo dev stack's own state).

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
TLS_ENABLED="${APP_TLS_ENABLED:-true}"
if [ "$TLS_ENABLED" = "true" ]; then
  SERVER_SCHEME="https"
  SERVER_CURL_ARGS="-k"
else
  SERVER_SCHEME="http"
  SERVER_CURL_ARGS=""
fi

ENGINE="${CONTAINER_ENGINE:-podman}"
if ! command -v "$ENGINE" >/dev/null 2>&1; then
  ENGINE=docker
fi

compose() {
  "$ENGINE" compose -f "$DEMO_DIR/docker-compose.yml" "$@"
}

wait_healthy() {
  echo "waiting for the demo stand to report healthy (this can take a few minutes the first time, mostly Keycloak)..."
  deadline=$(($(date +%s) + 180))
  while :; do
    # Plain-text `compose ps` output, not `--format '{{.Service}}...'` --
    # this podman-compose build doesn't expose a `.Service` field on its
    # `ps` template data, so a Go-template format string just errors on
    # every call. The plain STATUS column's own "(healthy)" suffix is
    # reliable across podman-compose versions.
    unhealthy="$(compose ps | tail -n +2 | grep -v '(healthy)')"
    if [ -z "$unhealthy" ]; then
      echo "all services healthy."
      break
    fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "timed out waiting for health. Current status:" >&2
      compose ps >&2
      exit 1
    fi
    sleep 3
  done
}

# P2-11's jenkins service alone, not the whole `compose ps` table --
# `wait_healthy` assumes every service in demo/docker-compose.yml was
# actually started under *this* compose project, which isn't true when
# `ports_already_up` reused a stack this file didn't start (commonly the
# root docker-compose.yml's own project) and only jenkins gets brought up
# fresh here. Jenkins' own JVM boot is meaningfully slower than the other
# services (a fresh JENKINS_HOME does one-time key generation).
wait_jenkins_healthy() {
  echo "waiting for jenkins to report healthy (JVM boot + first-run init -- can take a few minutes the first time)..."
  deadline=$(($(date +%s) + 300))
  while :; do
    # `compose ps <service>` isn't accepted by this podman-compose build
    # either ("unrecognized arguments") -- filter the plain, unscoped
    # table by container name instead.
    if compose ps | tail -n +2 | grep 'demo_jenkins_1' | grep -q '(healthy)'; then
      echo "jenkins healthy."
      break
    fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "timed out waiting for jenkins. Current status:" >&2
      compose ps >&2
      exit 1
    fi
    sleep 3
  done
}

ports_already_up() {
  # Same ports/credentials as the root docker-compose.yml on purpose (see
  # this file's header) -- if that stack (or a prior run of this one) is
  # already up and healthy, reuse it rather than trying to start a second
  # stack that would just fail on port conflicts, or tearing down
  # already-running containers no one asked to have stopped.
  for port in 5432 9092 8081 9000 8200; do
    if ! (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
      return 1
    fi
    exec 3>&- 3<&-
  done
  return 0
}

cmd_up() {
  if ports_already_up; then
    echo "== an equivalent stack is already up on the expected ports (5432/9092/8081/9000/8200) -- reusing it, not starting demo/docker-compose.yml =="
  else
    echo "== bringing up the demo stand (postgres, redpanda, keycloak, minio, vault) =="
    compose up -d postgres redpanda keycloak minio vault
    wait_healthy
  fi

  # P2-11's jenkins service, unconditionally: not one of the 5 ports
  # `ports_already_up` checks (a reused stack from before this addition
  # won't have it), and `compose up -d jenkins` targeted at just this one
  # service is a harmless no-op if it's already running -- never touches
  # whatever `ports_already_up` found.
  echo "== ensuring jenkins (P2-11) is up =="
  compose up -d jenkins
  wait_jenkins_healthy

  echo "== schema migration =="
  "$ROOT_DIR/scripts/migrate.sh"

  echo "== vault transit init =="
  "$ROOT_DIR/scripts/init-vault-transit.sh"

  echo "== minio bucket init =="
  "$ROOT_DIR/scripts/init-minio-bucket.sh"

  echo "== building the real server binary (release) =="
  (cd "$ROOT_DIR" && cargo build --release -p server)

  mkdir -p "$DEMO_DIR/data/repos"

  if [ -f "$DEMO_DIR/server.pid" ] && kill -0 "$(cat "$DEMO_DIR/server.pid")" 2>/dev/null; then
    echo "server already running (pid $(cat "$DEMO_DIR/server.pid")), leaving it up."
  else
    echo "== starting the server =="
    # NF-32 (found live, scenario_agent_gateway.sh's own 7F step): the
    # real isolated-Job validate_proposed_change path needs an image on
    # the allowlist (NF-1's own fail-closed default is empty) and a
    # `git_clone_base_url` the Job's own pod -- on the cluster network,
    # not sharing this host's -- can actually reach; `127.0.0.1` only
    # ever works when the pod shares this host's network namespace (see
    # `git_clone_base_url`'s own doc in `config.rs`), which this
    # project's real dev cluster doesn't set up for these Jobs. Detected
    # via `hostname -I`'s first real address, not hardcoded, since this
    # is genuinely different per machine -- a real deployment still needs
    # to override `APP_GIT_CLONE_BASE_URL` itself if this guess is wrong
    # (multiple NICs, a cluster on a different host entirely).
    LAN_ADDR="$(hostname -I 2>/dev/null | awk '{print $1}')"
    if [ -z "$LAN_ADDR" ]; then
      echo "warning: could not auto-detect a LAN address; validate_proposed_change's real k8s Job path (7F) may not reach this server -- set APP_GIT_CLONE_BASE_URL yourself if so." >&2
      LAN_ADDR="127.0.0.1"
    fi
    # P3-6: APP_SSH_HOST_KEY_PATH pinned under demo/data/ explicitly, same
    # reasoning as APP_REPO_ROOT below it -- AppConfig's own default
    # ("./data/ssh_host_key") is relative to wherever this script itself
    # was invoked from, not to $DEMO_DIR, and would otherwise leave a
    # stray host-key file outside the demo stand's own scoped data dir.
    APP_REPO_ROOT="$DEMO_DIR/data/repos" \
      APP_SSH_HOST_KEY_PATH="$DEMO_DIR/data/ssh_host_key" \
      APP_VALIDATION_IMAGE_ALLOWLIST="${APP_VALIDATION_IMAGE_ALLOWLIST:-docker.io/alpine/git:latest}" \
      APP_TLS_ENABLED="$TLS_ENABLED" \
      APP_GIT_CLONE_BASE_URL="${APP_GIT_CLONE_BASE_URL:-$SERVER_SCHEME://$LAN_ADDR:8080}" \
      "$ROOT_DIR/target/release/server" >"$DEMO_DIR/server.log" 2>&1 &
    echo $! >"$DEMO_DIR/server.pid"
    echo "server pid $(cat "$DEMO_DIR/server.pid"), logging to $DEMO_DIR/server.log"
  fi

  echo "== waiting for the server to accept connections on 127.0.0.1:8080 =="
  # No -f: any real HTTP response (even a 401) means the server is up --
  # this only needs to distinguish "listening" from "connection refused"
  # (curl exit 7), not check the response's status code.
  deadline=$(($(date +%s) + 60))
  while ! curl $SERVER_CURL_ARGS -s -o /dev/null "$SERVER_SCHEME://127.0.0.1:8080/orgs" 2>/dev/null; do
    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "server never came up -- check $DEMO_DIR/server.log" >&2
      tail -n 60 "$DEMO_DIR/server.log" >&2 || true
      exit 1
    fi
    sleep 1
  done
  echo "server is up. Run ./demo/scenario.sh next."
}

cmd_down() {
  if [ -f "$DEMO_DIR/server.pid" ]; then
    pid="$(cat "$DEMO_DIR/server.pid")"
    if kill -0 "$pid" 2>/dev/null; then
      echo "stopping server (pid $pid)"
      kill "$pid"
    fi
    rm -f "$DEMO_DIR/server.pid"
  fi
  # Only tear down infra this script itself started (`compose ps -q`
  # returns nothing if demo/docker-compose.yml was never brought up --
  # e.g. `cmd_up` reused an already-running equivalent stack instead).
  # Never stop a stack this script didn't start.
  if [ -n "$(compose ps -q 2>/dev/null)" ]; then
    echo "tearing down the demo stand"
    compose down -v
  else
    echo "no demo-stand-owned containers to tear down (an already-running stack was reused by 'up' and is left as-is)."
  fi
}

case "${1:-}" in
  up) cmd_up ;;
  down) cmd_down ;;
  *)
    echo "usage: $0 {up|down}" >&2
    exit 1
    ;;
esac
