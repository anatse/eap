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

ENGINE="${CONTAINER_ENGINE:-podman}"
if ! command -v "$ENGINE" >/dev/null 2>&1; then
  ENGINE=docker
fi

compose() {
  "$ENGINE" compose -f "$DEMO_DIR/docker-compose.yml" "$@"
}

wait_healthy() {
  echo "waiting for the demo stand to report healthy (this can take ~60s the first time, mostly Keycloak)..."
  deadline=$(($(date +%s) + 180))
  while :; do
    unhealthy="$(compose ps --format '{{.Service}} {{.Health}}' | awk '$2 != "healthy" { print }')"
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
    compose up -d
    wait_healthy
  fi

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
    APP_REPO_ROOT="$DEMO_DIR/data/repos" \
      "$ROOT_DIR/target/release/server" >"$DEMO_DIR/server.log" 2>&1 &
    echo $! >"$DEMO_DIR/server.pid"
    echo "server pid $(cat "$DEMO_DIR/server.pid"), logging to $DEMO_DIR/server.log"
  fi

  echo "== waiting for the server to accept connections on 127.0.0.1:8080 =="
  # No -f: any real HTTP response (even a 401) means the server is up --
  # this only needs to distinguish "listening" from "connection refused"
  # (curl exit 7), not check the response's status code.
  deadline=$(($(date +%s) + 60))
  while ! curl -s -o /dev/null "http://127.0.0.1:8080/orgs" 2>/dev/null; do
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
