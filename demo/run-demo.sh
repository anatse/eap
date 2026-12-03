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
# By default server logs/PID and repo data live under demo/. Set
# APP_RUNTIME_DIR to move all mutable server state outside the checkout.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
# Mutable runtime state can live outside every agent checkout.
RUNTIME_DIR="${APP_RUNTIME_DIR:-$DEMO_DIR}"
RUNTIME_DATA_DIR="$RUNTIME_DIR/data"
RUNTIME_REPO_ROOT="$RUNTIME_DATA_DIR/repos"
RUNTIME_SSH_HOST_KEY_PATH="$RUNTIME_DATA_DIR/ssh_host_key"
RUNTIME_SEARCH_INDEX_DIR="${APP_SEARCH_INDEX_DIR:-$RUNTIME_DATA_DIR/search-index}"
RUNTIME_KEYCLOAK_JWKS_STATE_PATH="${APP_KEYCLOAK_JWKS_STATE_PATH:-$RUNTIME_DATA_DIR/keycloak-jwks.json}"
RUNTIME_TLS_CERT_PATH="${APP_TLS_CERT_PATH:-$RUNTIME_DATA_DIR/server_tls_cert.pem}"
RUNTIME_TLS_KEY_PATH="${APP_TLS_KEY_PATH:-$RUNTIME_DATA_DIR/server_tls_key.pem}"
RUNTIME_EMBEDDING_MODEL_DIR="${APP_EMBEDDING_MODEL_DIR:-$RUNTIME_DATA_DIR/embedding-model}"
RUNTIME_BLOB_STORE_FS_ROOT="${APP_BLOB_STORE_FS_ROOT:-$RUNTIME_DATA_DIR/blob-store}"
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

# The primary development stack on this machine is the real bare-metal
# Minikube cluster from k8s/dev-stack, not demo/docker-compose.yml.  It uses
# hostNetwork for the same local-dev ports, so a port-only check cannot tell
# the two stacks apart.  Detect the Kubernetes workloads first; otherwise
# this script can accidentally try to initialise a Kubernetes-owned service
# through Podman's container API (and fail even though the service is healthy).
k8s_infra_present() {
  command -v kubectl >/dev/null 2>&1 || return 1
  kubectl get namespace platform-dev >/dev/null 2>&1 || return 1

  for app in postgres redpanda keycloak minio vault; do
    kubectl -n platform-dev get pods -l "app=$app" --no-headers 2>/dev/null | grep -q . || return 1
  done
}

k8s_infra_ready() {
  k8s_infra_present || return 1

  for app in postgres redpanda keycloak minio vault; do
    kubectl -n platform-dev get pods -l "app=$app" \
      -o jsonpath='{range .items[*].status.conditions[?(@.type=="Ready")]}{.status}{"\n"}{end}' \
      2>/dev/null | grep -qx 'True' || return 1
  done
  # Kubernetes readiness is established by the workload probes above. The
  # service ports are checked by the migration/server startup steps that use
  # them; repeating a host TCP probe here can reject a healthy cluster when
  # the API and service networking use different host interfaces.
  return 0
}

init_k8s_dependencies() {
  vault_pod="$(kubectl -n platform-dev get pod -l app=vault -o jsonpath='{.items[0].metadata.name}')"
  minio_pod="$(kubectl -n platform-dev get pod -l app=minio -o jsonpath='{.items[0].metadata.name}')"

  if kubectl -n platform-dev exec "$vault_pod" -- env VAULT_TOKEN=platform-dev-root-token \
      vault secrets list -format=json 2>/dev/null | grep -q '"transit/"'; then
    echo "vault transit engine already enabled (Kubernetes)"
  else
    kubectl -n platform-dev exec "$vault_pod" -- \
      env VAULT_TOKEN=platform-dev-root-token vault secrets enable transit
  fi
  kubectl -n platform-dev exec "$vault_pod" -- env VAULT_TOKEN=platform-dev-root-token \
    vault write -f transit/keys/platform-secrets-kek >/dev/null
  echo "vault transit ready (Kubernetes)"

  kubectl -n platform-dev exec "$minio_pod" -- \
    mc alias set local http://127.0.0.1:9000 platform platform123 >/dev/null
  kubectl -n platform-dev exec "$minio_pod" -- \
    mc mb local/blobtest --ignore-existing >/dev/null
  echo "MinIO bucket ready (Kubernetes)"
}

cmd_up() {
  infra_owner=""
  if k8s_infra_ready; then
    infra_owner="kubernetes"
    echo "== Kubernetes/Minikube infrastructure is already up; reusing it (no Podman compose) =="
    init_k8s_dependencies
  elif k8s_infra_present; then
    echo "Kubernetes infrastructure is present but not Ready; refusing Podman compose fallback." >&2
    echo "Fix the platform-dev workloads and rerun this command." >&2
    return 1
  elif ports_already_up; then
    infra_owner="external"
    echo "== an equivalent stack is already up on the expected ports (5432/9092/8081/9000/8200) -- reusing it, not starting demo/docker-compose.yml =="
  else
    infra_owner="demo"
    echo "== bringing up the demo stand (postgres, redpanda, keycloak, minio, vault) =="
    compose up -d postgres redpanda keycloak minio vault
    wait_healthy
  fi

  # P2-11's jenkins service, unconditionally: not one of the 5 ports
  # `ports_already_up` checks (a reused stack from before this addition
  # won't have it), and `compose up -d jenkins` targeted at just this one
  # service is a harmless no-op if it's already running -- never touches
  # whatever `ports_already_up` found.
  if [ "$infra_owner" = "kubernetes" ]; then
    echo "== Kubernetes mode: leaving Jenkins outside this infrastructure startup =="
  else
    echo "== ensuring jenkins (P2-11) is up =="
    compose up -d jenkins
    wait_jenkins_healthy
  fi

  echo "== schema migration =="
  "$ROOT_DIR/scripts/migrate.sh"

  echo "== vault transit init =="
  if [ "$infra_owner" = "kubernetes" ]; then
    : # Already initialised through kubectl above.
  else
    "$ROOT_DIR/scripts/init-vault-transit.sh"
  fi

  echo "== minio bucket init =="
  if [ "$infra_owner" = "kubernetes" ]; then
    : # Already initialised through kubectl above.
  else
    "$ROOT_DIR/scripts/init-minio-bucket.sh"
  fi

  echo "== building the real server binary (release) =="
  (cd "$ROOT_DIR" && \
    APP_BUILD_GIT_SHA="${APP_BUILD_GIT_SHA:-$(git rev-parse HEAD)}" \
    APP_BUILD_TIMESTAMP="${APP_BUILD_TIMESTAMP:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}" \
    cargo build --release -p server)

  mkdir -p "$RUNTIME_REPO_ROOT" "$RUNTIME_DIR"

  if [ -f "$RUNTIME_DIR/server.pid" ] && kill -0 "$(cat "$RUNTIME_DIR/server.pid")" 2>/dev/null; then
    echo "server already running (pid $(cat "$RUNTIME_DIR/server.pid")), leaving it up."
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
    # from Kubernetes InternalIP when a cluster owns the dev stack. This is
    # the address managed Jobs can route to from their Pod network; hostname
    # -I is only a fallback because VPN/Wi-Fi interfaces make its ordering
    # ambiguous. A remote cluster can override APP_GIT_CLONE_BASE_URL.
    LAN_ADDR="${APP_GIT_NODE_ADDRESS:-}"
    if [ -z "$LAN_ADDR" ] && [ "$infra_owner" = "kubernetes" ]; then
      LAN_ADDR="$(kubectl get nodes -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}' 2>/dev/null || true)"
    fi
    if [ -z "$LAN_ADDR" ]; then
      LAN_ADDR="$(hostname -I 2>/dev/null | awk '{print $1}')"
    fi
    if [ -z "$LAN_ADDR" ]; then
      echo "warning: could not auto-detect a LAN address; validate_proposed_change's real k8s Job path (7F) may not reach this server -- set APP_GIT_CLONE_BASE_URL yourself if so." >&2
      LAN_ADDR="127.0.0.1"
    fi
    # P3-6: pin mutable paths under the selected runtime directory. AppConfig
    # defaults are relative to the caller's cwd, which is unsafe when two
    # agents launch the same binary from different worktrees.
    # The prebuilt ONNX Runtime uses OpenMP for some operators; fastembed's
    # intra-op setting does not cap those workers. Keep the process-wide OpenMP
    # pool bounded so background inference cannot consume every CPU.
    # The managed worker reaches the host-networked server through the node
    # address, rather than the browser's localhost origin. Keep the MCP
    # DNS-rebinding guard enabled, but permit that deployed endpoint.
    # 2026-11-23: /tmp on the dev host is a usrquota'd tmpfs (a per-user hard quota, set by
  # systemd-user-runtime-dir), and the platform's own repository writes died on
  # "Disk quota exceeded" while unrelated projects legitimately filled /tmp. The
  # server's temporaries -- gitoxide loose-object temps and friends -- belong on
  # the runtime directory's real disk; an operator who exports TMPDIR keeps theirs.
  mkdir -p "${TMPDIR:-$RUNTIME_DIR/tmp}"
  APP_REPO_ROOT="$RUNTIME_REPO_ROOT" \
      APP_SSH_HOST_KEY_PATH="$RUNTIME_SSH_HOST_KEY_PATH" \
      APP_SEARCH_INDEX_DIR="$RUNTIME_SEARCH_INDEX_DIR" \
      APP_KEYCLOAK_JWKS_STATE_PATH="$RUNTIME_KEYCLOAK_JWKS_STATE_PATH" \
      APP_TLS_CERT_PATH="$RUNTIME_TLS_CERT_PATH" \
      APP_TLS_KEY_PATH="$RUNTIME_TLS_KEY_PATH" \
      APP_EMBEDDING_MODEL_DIR="$RUNTIME_EMBEDDING_MODEL_DIR" \
      APP_BLOB_STORE_FS_ROOT="$RUNTIME_BLOB_STORE_FS_ROOT" \
      APP_VALIDATION_IMAGE_ALLOWLIST="${APP_VALIDATION_IMAGE_ALLOWLIST:-docker.io/alpine/git:latest,docker.io/library/rust:1.98.1-slim-trixie,docker.io/library/node:22-bookworm-slim}" \
      APP_MCP_ALLOWED_HOSTS="${APP_MCP_ALLOWED_HOSTS:-localhost,127.0.0.1,::1,$LAN_ADDR:8080}" \
      APP_MCP_RATE_LIMIT_BURST="${APP_MCP_RATE_LIMIT_BURST:-100}" \
      APP_MCP_RATE_LIMIT_REFILL_PER_SEC="${APP_MCP_RATE_LIMIT_REFILL_PER_SEC:-1}" \
      APP_TOKIO_WORKER_THREADS="${APP_TOKIO_WORKER_THREADS:-16}" \
      APP_EMBEDDING_INTRA_THREADS="${APP_EMBEDDING_INTRA_THREADS:-4}" \
      APP_EMBEDDING_BATCH_SIZE="${APP_EMBEDDING_BATCH_SIZE:-1}" \
      APP_INDEX_BACKFILL_CONCURRENCY="${APP_INDEX_BACKFILL_CONCURRENCY:-1}" \
      OMP_NUM_THREADS="${OMP_NUM_THREADS:-4}" \
      OMP_DYNAMIC="${OMP_DYNAMIC:-FALSE}" \
      MALLOC_CONF="${MALLOC_CONF:-background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:1000,narenas:16}" \
      APP_TLS_ENABLED="$TLS_ENABLED" \
      APP_GIT_CLONE_BASE_URL="${APP_GIT_CLONE_BASE_URL:-$SERVER_SCHEME://$LAN_ADDR:8080}" \
      TMPDIR="${TMPDIR:-$RUNTIME_DIR/tmp}" \
      sh "$ROOT_DIR/scripts/with-model-gateway.sh" "$ROOT_DIR/target/release/server" >"$RUNTIME_DIR/server.log" 2>&1 &
    echo $! >"$RUNTIME_DIR/server.pid"
    echo "server pid $(cat "$RUNTIME_DIR/server.pid"), logging to $RUNTIME_DIR/server.log"
  fi

  echo "== waiting for the server to accept connections on 127.0.0.1:8080 =="
  # No -f: any real HTTP response (even a 401) means the server is up --
  # this only needs to distinguish "listening" from "connection refused"
  # (curl exit 7), not check the response's status code.
  deadline=$(($(date +%s) + 60))
  while ! curl $SERVER_CURL_ARGS -s -o /dev/null "$SERVER_SCHEME://127.0.0.1:8080/orgs" 2>/dev/null; do
    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "server never came up -- check $RUNTIME_DIR/server.log" >&2
      tail -n 60 "$RUNTIME_DIR/server.log" >&2 || true
      exit 1
    fi
    sleep 1
  done
  echo "server is up. Run ./demo/scenario.sh next."
}

cmd_down() {
  if [ -f "$RUNTIME_DIR/server.pid" ]; then
    pid="$(cat "$RUNTIME_DIR/server.pid")"
    if kill -0 "$pid" 2>/dev/null; then
      echo "stopping server (pid $pid)"
      kill "$pid"
    fi
    rm -f "$RUNTIME_DIR/server.pid"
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
