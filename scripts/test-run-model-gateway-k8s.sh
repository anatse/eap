#!/bin/sh
# Proves scripts/run-model-gateway-k8s.sh and the gateway address it hands to scripts/run-agent-controller-k8s.sh against stand-ins for the commands
# that touch a cluster (podman, sudo, ctr, kubectl): what the scripts do, in which order, and with which values. It cannot show that a real node
# starts the pods; that is the first run of the script on the stand.
#
# Usage: scripts/test-run-model-gateway-k8s.sh [path-of-the-gateway-script-to-test]   (the argument lets a red run test a broken copy)
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
SCRIPT="${1:-$HERE/run-model-gateway-k8s.sh}"
# A copy under test sits next to the real one, so $0/.. still finds the repository.
[ -f "$SCRIPT" ] || { echo "no such script: $SCRIPT" >&2; exit 2; }
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
fail() { echo "FAIL: $*" >&2; echo "--- calls:" >&2; cat "$WORK/calls" >&2 2>/dev/null || true; exit 1; }

mkdir -p "$WORK/bin" "$WORK/state"
cat > "$WORK/bin/podman" <<'FAKE'
#!/bin/sh
echo "podman $*" >> "$CALLS"
if [ "$1" = save ]; then shift; while [ $# -gt 0 ]; do [ "$1" = -o ] && : > "$2"; shift; done; fi
FAKE
cat > "$WORK/bin/sudo" <<'FAKE'
#!/bin/sh
exec "$@"
FAKE
cat > "$WORK/bin/ctr" <<'FAKE'
#!/bin/sh
echo "ctr $*" >> "$CALLS"
case "$*" in
  *"images ls"*)
    for image in localhost/enterprise-git-platform/model-gateway:dev localhost/enterprise-git-platform/agent-controller:dev localhost/enterprise-git-platform/managed-agent-worker:dev; do
      echo "$image application/vnd.oci.image.index.v1+json sha256:0123abcd 10MiB linux/amd64 -"
    done ;;
esac
FAKE
cat > "$WORK/bin/kubectl" <<'FAKE'
#!/bin/sh
# The words after --context X and -n X; the full line goes to the log.
echo "kubectl $*" >> "$CALLS"
while [ "${1:-}" = --context ] || [ "${1:-}" = -n ]; do shift 2; done
case "$1 $2" in
  "get secret") [ -e "$STATE/secret-$3" ] && exit 0 || exit 1 ;;
  "get node") echo 10.9.8.7 ;;
  "get configmap") printf '%s' "${FAKE_CM_URL:-}" ;;
  "create secret"|"create configmap")
    # Print the request as the real command would print a manifest, so that `apply -f -` receives it.
    echo "created: $*" ;;
  "apply -f")
    # `apply -f -` reads a manifest from stdin; `apply -f FILE` is only logged.
    [ "$3" = - ] || exit 0
    n=$(ls "$STATE" | grep -c '^applied-' || true); cat > "$STATE/applied-$n"
    for name in model-gateway-runtime model-gateway-control-plane; do grep -q "create secret generic $name" "$STATE/applied-$n" && : > "$STATE/secret-$name"; done
    true ;;
  "delete -f") n=$(ls "$STATE" | grep -c '^deleted-' || true); cat > "$STATE/deleted-$n" ;;
  "rollout status") [ -n "${FAKE_ROLLOUT_FAIL:-}" ] && exit 1 || true ;;
esac
exit 0
FAKE
cat > "$WORK/bin/migrate" <<'FAKE'
#!/bin/sh
echo "migrate" >> "$CALLS"
FAKE
chmod +x "$WORK/bin/"*
export PATH="$WORK/bin:$PATH" CALLS="$WORK/calls" STATE="$WORK/state"
reset_cluster() { rm -rf "$WORK/state"; mkdir -p "$WORK/state"; : > "$CALLS"; }
line_of() { grep -n -m1 -- "$1" "$CALLS" | cut -d: -f1; }
run_up() { env MODEL_GATEWAY_MIGRATE_SCRIPT="$WORK/bin/migrate" "$@" sh "$SCRIPT" up > "$WORK/out" 2>&1; }

echo "1. a first run: migrate, build, load, Secrets from the node address, the manifest with the local image, restart, wait"
reset_cluster
run_up || { cat "$WORK/out" >&2; fail "up failed on an empty cluster"; }
for step in "migrate" "podman build --pull=never -f Dockerfile --target runtime-model-gateway -t localhost/enterprise-git-platform/model-gateway:dev" "ctr -n k8s.io images import" "get node" "create secret generic model-gateway-runtime" "create secret generic model-gateway-control-plane" "rollout restart deployment/model-gateway" "rollout status deployment/model-gateway"; do
  [ -n "$(line_of "$step")" ] || fail "step missing: $step"
done
[ "$(line_of migrate)" -lt "$(line_of 'podman build')" ] || fail "the database is migrated before the image is built"
[ "$(line_of 'images import')" -lt "$(line_of 'rollout restart')" ] || fail "the image is loaded before the pods are restarted"
[ "$(line_of 'rollout restart')" -lt "$(line_of 'rollout status')" ] || fail "the restart comes before the wait"
grep -q 'database-url=postgres://platform:platform@10.9.8.7:5432/platform' "$CALLS" || fail "the database address is the node's, not 127.0.0.1"
grep -q 'vault-addr=http://10.9.8.7:8200' "$CALLS" || fail "the Vault address is the node's"
grep -q 'vault-token=platform-dev-root-token' "$CALLS" || fail "the dev Vault token"
token=$(grep -o 'create secret generic model-gateway-control-plane --from-literal=token=[0-9a-f]*' "$CALLS" | sed 's/.*token=//')
[ "${#token}" -eq 64 ] || fail "the control-plane token is 64 hex characters, got '${token}'"
applied=$(cat "$WORK"/state/applied-* )
echo "$applied" | grep -q 'image: localhost/enterprise-git-platform/model-gateway:dev' || fail "the manifest names the local image"
echo "$applied" | grep -q 'imagePullPolicy: Never' || fail "the local image is never pulled"
echo "$applied" | grep -q 'docker.io/anatolse' && fail "the published image is still named"
echo "$applied" | grep -q 'kind: Deployment' || fail "the Deployment is applied"
grep -q 'http://model-gateway.platform-dev.svc.cluster.local:8081' "$WORK/out" || fail "the address for the controller is printed"

echo "2. a repeat keeps the Secrets; the token is not made again"
: > "$CALLS"
run_up || fail "the repeat failed"
grep -q 'create secret' "$CALLS" && fail "a repeat run re-created a Secret that was there"
grep -q 'keeping the existing Secret model-gateway-runtime' "$WORK/out" || fail "the repeat does not say it keeps the runtime Secret"
grep -q 'rollout restart' "$CALLS" || fail "a repeat still restarts the pods (a rebuilt :dev image has the same tag)"

echo "3. what the caller sets replaces the Secret it names; the token is rotated only on request"
: > "$CALLS"
run_up GATEWAY_DATABASE_URL=postgres://u:p@db.example:5432/x || fail "up failed with a database address"
grep -q 'create secret generic model-gateway-runtime --from-literal=database-url=postgres://u:p@db.example:5432/x' "$CALLS" || fail "the given database address is not used"
grep -q 'create secret generic model-gateway-control-plane' "$CALLS" && fail "the token was made again without a request"
: > "$CALLS"
run_up ROTATE_SERVICE_TOKEN=1 || fail "up failed with a rotation"
grep -q 'create secret generic model-gateway-control-plane' "$CALLS" || fail "the token was not rotated on request"

echo "4. a gateway that does not become ready is a failure that shows its log"
: > "$CALLS"
if run_up FAKE_ROLLOUT_FAIL=1; then fail "up said success for a gateway that is not ready"; fi
grep -q 'logs -l app.kubernetes.io/name=model-gateway' "$CALLS" || fail "the failure does not show the log"
grep -q 'reachable from the pod network' "$WORK/out" || fail "the failure does not name the usual cause"

echo "5. down removes the workload and keeps the Secrets unless asked"
: > "$CALLS"
sh "$SCRIPT" down > "$WORK/out" 2>&1 || fail "down failed"
grep -q 'delete -f -' "$CALLS" || fail "down did not delete the manifest"
grep -q 'delete secret' "$CALLS" && fail "down deleted the Secrets"
: > "$CALLS"
env PURGE_SECRETS=1 sh "$SCRIPT" down > "$WORK/out" 2>&1 || fail "down with a purge failed"
grep -q 'delete secret model-gateway-runtime model-gateway-control-plane' "$CALLS" || fail "a purge keeps the Secrets"

echo "6. status says what is missing and what the controller was told"
reset_cluster
sh "$SCRIPT" status > "$WORK/out" 2>&1 || fail "status failed"
grep -q 'Secret model-gateway-runtime: MISSING' "$WORK/out" || fail "status does not report a missing Secret"
grep -q 'its Jobs call the provider directly' "$WORK/out" || fail "status does not say the controller has no gateway"
: > "$STATE/secret-model-gateway-runtime"
env FAKE_CM_URL=http://gw:8081 sh "$SCRIPT" status > "$WORK/out" 2>&1
grep -q 'Secret model-gateway-runtime: present' "$WORK/out" || fail "status does not report a present Secret"
grep -q 'told the gateway is at: http://gw:8081' "$WORK/out" || fail "status does not show the address the controller has"

echo "7. the controller script hands the gateway address to the controller's ConfigMap, and the manifest reads it"
reset_cluster
controller_env="APP_AGENT_CONTROLLER_TOKEN=t APP_WORKER_REPOSITORY_URL=https://r APP_WORKER_MODEL_URL=http://m/v1 APP_WORKER_MODEL_API_KEY=k APP_WORKER_CHECK_COMMAND=true"
env $controller_env APP_MODEL_GATEWAY_URL=http://model-gateway.platform-dev.svc.cluster.local:8081 sh "$HERE/run-agent-controller-k8s.sh" up > "$WORK/out" 2>&1 || { cat "$WORK/out" >&2; fail "the controller script failed"; }
grep -q 'create configmap agent-controller-config .*--from-literal=model-gateway-url=http://model-gateway.platform-dev.svc.cluster.local:8081' "$CALLS" || fail "the controller's ConfigMap does not carry the gateway address"
: > "$CALLS"
env $controller_env sh "$HERE/run-agent-controller-k8s.sh" up > "$WORK/out" 2>&1 || fail "the controller script failed without a gateway"
grep -q 'create configmap agent-controller-config .*--from-literal=model-gateway-url= ' "$CALLS" || fail "without a gateway the address is not empty"
awk '/- name: APP_MODEL_GATEWAY_URL/{f=1; next} f&&/- name:/{f=0} f&&/key: model-gateway-url/{k=1} f&&/optional: true/{o=1} END{exit !(k&&o)}' "$ROOT/k8s/dev-stack/agent-controller.yaml" || fail "the controller's manifest does not read model-gateway-url as an optional key"

echo "8. the report reads the database of a given run, the latest shadow run without an id, and refuses what is not a run id"
reset_cluster
RUN=58c62e90-3ffa-4a49-8f29-ce9093ca7267
sh "$SCRIPT" report "$RUN" > "$WORK/out" 2>&1 || { cat "$WORK/out" >&2; fail "report failed"; }
[ "$(grep -c 'exec deploy/postgres -- psql -U platform -d platform' "$CALLS")" -eq 3 ] || fail "report does not ask the database three things"
grep -q "model_gateway_usage_observation o WHERE o.agent_run_id = '$RUN'" "$CALLS" || fail "report does not ask about the given run"
grep -q "count(\*) FROM deployment_token_usage_event WHERE agent_run_id = '$RUN') AS ledger_rows" "$CALLS" || fail "report does not count the run's ledger rows"
: > "$CALLS"
sh "$SCRIPT" report > "$WORK/out" 2>&1 || fail "report without a run failed"
grep -q "ORDER BY observed_at DESC LIMIT 1" "$CALLS" || fail "report without an id does not take the latest shadow run"
: > "$CALLS"
if sh "$SCRIPT" report "1; DROP TABLE agent_run" > "$WORK/out" 2>&1; then fail "report accepted a value that is not a run id"; fi
if sh "$SCRIPT" report "1234" > "$WORK/out" 2>&1; then fail "report accepted a short value"; fi
# As long as a run id, with a quote in it.
if sh "$SCRIPT" report "58c62e90-3ffa-4a49-8f29-ce9093ca726'" > "$WORK/out" 2>&1; then fail "report accepted a run id with a quote in it"; fi
grep -q 'psql' "$CALLS" && fail "report reached the database with a value that is not a run id"

echo "ok"
