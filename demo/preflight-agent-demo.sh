#!/bin/sh
# Operational preflight for the partner-facing agent showcase.
# It checks the things that otherwise fail only after an agent has already
# created a proposal: API reachability, schema, Kubernetes/CNI, clone URL,
# and the validation image allowlist.

set -u

BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
VALIDATION_IMAGE="${AGENT_VALIDATION_IMAGE:-docker.io/alpine/git:latest}"
DATABASE_URL_VALUE="${DATABASE_URL:-postgres://platform:platform@127.0.0.1:5432/platform}"
CLONE_BASE="${APP_GIT_CLONE_BASE_URL:-}"
ALLOWLIST="${APP_VALIDATION_IMAGE_ALLOWLIST:-docker.io/alpine/git:latest,docker.io/library/rust:1.98.1-slim-trixie,docker.io/library/node:22-bookworm-slim}"
REQUIRE_KUBERNETES="${AGENT_REQUIRE_KUBERNETES:-false}"
PASS=0
WARN=0
FAIL=0

ok() {
  PASS=$((PASS + 1))
  echo "PASS: $*"
}

warn() {
  WARN=$((WARN + 1))
  echo "WARN: $*"
}

bad() {
  FAIL=$((FAIL + 1))
  echo "FAIL: $*"
}

require_command() {
  if command -v "$1" >/dev/null 2>&1; then
    ok "$1 is installed"
  else
    bad "$1 is required; install it before running the agent demo"
  fi
}

echo "== agent demo preflight =="
case "$BASE" in
  http://*|https://*) ok "API URL has a supported HTTP scheme: $BASE" ;;
  *) bad "APP_BASE_URL must start with http:// or https:// (got: $BASE)" ;;
esac

require_command curl
require_command git
require_command jq

case "$BASE" in
  https://*)
    if curl -ksf "$BASE/healthz" >/dev/null 2>&1; then ok "API health endpoint is reachable"; else bad "API is not reachable at $BASE/healthz; run ./demo/run-demo.sh up"; fi
    ;;
  *)
    if curl -sf "$BASE/healthz" >/dev/null 2>&1; then ok "API health endpoint is reachable"; else bad "API is not reachable at $BASE/healthz; run ./demo/run-demo.sh up"; fi
    ;;
esac

if command -v psql >/dev/null 2>&1; then
  if changelog_count="$(psql "$DATABASE_URL_VALUE" -Atqc 'SELECT COUNT(*) FROM databasechangelog' 2>/dev/null)" && [ "${changelog_count:-0}" -gt 0 ] 2>/dev/null; then
    ok "Liquibase schema is present ($changelog_count applied changesets)"
  else
    bad "Liquibase schema is unavailable; run ./scripts/migrate.sh against the active Postgres"
  fi
else
  warn "psql is not installed; schema migration cannot be verified locally"
fi

case ",$ALLOWLIST," in
  *,"$VALIDATION_IMAGE",*) ok "validation image is present in the configured allowlist: $VALIDATION_IMAGE" ;;
  *) bad "validation image $VALIDATION_IMAGE is not in APP_VALIDATION_IMAGE_ALLOWLIST; export the same allowlist used by the server" ;;
esac

if [ -n "$CLONE_BASE" ]; then
  case "$CLONE_BASE" in
    http://*|https://*) ok "agent validation clone URL has a supported HTTP scheme: $CLONE_BASE" ;;
    *) bad "APP_GIT_CLONE_BASE_URL must start with http:// or https:// (got: $CLONE_BASE)" ;;
  esac
else
  warn "APP_GIT_CLONE_BASE_URL is not visible in this shell; the running server must expose a clone URL reachable from the validation Job"
fi

KUBERNETES_READY=false
if command -v kubectl >/dev/null 2>&1 && kubectl get nodes >/dev/null 2>&1; then
  ready_nodes="$(kubectl get nodes --no-headers 2>/dev/null | awk '$2 == "Ready" { count++ } END { print count + 0 }')"
  if [ "${ready_nodes:-0}" -gt 0 ] 2>/dev/null; then
    ok "Kubernetes has $ready_nodes Ready node(s)"
    KUBERNETES_READY=true
  else
    bad "Kubernetes is reachable but has no Ready nodes"
  fi

  cni_rows="$(kubectl get pods -A --no-headers 2>/dev/null | grep -Ei 'flannel|calico|cilium|weave' || true)"
  if echo "$cni_rows" | grep -Eq '[[:space:]]Running[[:space:]]'; then
    ok "a CNI pod is Running"
  else
    bad "Kubernetes is reachable but no Running flannel/calico/cilium/weave pod was found"
  fi
else
  if [ "$REQUIRE_KUBERNETES" = "true" ]; then
    bad "Kubernetes is required but kubectl cannot reach a cluster"
  else
    warn "Kubernetes is not reachable; validation step will be skipped by the scenario"
  fi
fi

if [ "$REQUIRE_KUBERNETES" = "true" ] && [ "$KUBERNETES_READY" != "true" ]; then
  bad "AGENT_REQUIRE_KUBERNETES=true but no usable Kubernetes cluster was detected"
fi

echo "== preflight summary: $PASS passed, $WARN warning(s), $FAIL failed =="
[ "$FAIL" -eq 0 ]
