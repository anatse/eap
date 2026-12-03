#!/bin/sh
# Deploys the Model Gateway to the dev-stack cluster the way scripts/run-agent-controller-k8s.sh deploys the controller: builds the image, loads it
# into the node's containerd, creates the Secrets the manifest reads, applies k8s/dev-stack/model-gateway.yaml with the local image, restarts the
# pods (a rebuilt `:dev` image keeps its tag) and waits until they are ready. Ready means /readyz answers, which needs the database.
#
# Usage: scripts/run-model-gateway-k8s.sh [up|down|status]
#   up      migrate (db/changelogs), build, load, create Secrets, apply, restart, wait. Safe to repeat.
#   down    delete the Deployment, Service, ServiceAccount and ConfigMap. The Secrets stay unless PURGE_SECRETS=1.
#   status  what is deployed and what the controller was told.
#   report [RUN_ID]  what the gateway saw of a shadow run against what the worker reported (the latest shadow run if no id is given). Reads
#           the database through the postgres pod; POSTGRES_USER / POSTGRES_DB default to the dev stack's (platform / platform).
#
# Settings (all optional; the defaults are the dev stack's):
#   MODEL_GATEWAY_NAMESPACE      platform-dev
#   MODEL_GATEWAY_IMAGE          localhost/enterprise-git-platform/model-gateway:dev
#   GATEWAY_DATABASE_URL         postgres://platform:platform@<node address>:5432/platform   (the pod network reaches the node, not 127.0.0.1)
#   GATEWAY_VAULT_ADDR           http://<node address>:8200
#   GATEWAY_VAULT_TOKEN          platform-dev-root-token
#   GATEWAY_VAULT_KEY_NAME       platform-secrets-kek
#   SKIP_MIGRATE=1               do not run scripts/migrate.sh first
#   ROTATE_SERVICE_TOKEN=1       make a new control-plane token (the server and the gateway must both be restarted afterwards)
#   KUBE_CONTEXT                 kubectl --context to use (default: the current context, as the controller script does)
# A Secret that already exists is kept as it is unless you set its GATEWAY_* settings again: a repeat run does not undo what you configured.
set -eu

namespace=${MODEL_GATEWAY_NAMESPACE:-platform-dev}
gateway_image=${MODEL_GATEWAY_IMAGE:-localhost/enterprise-git-platform/model-gateway:dev}
repo_root=$(cd "$(dirname "$0")/.." && pwd)
manifest=$repo_root/k8s/dev-stack/model-gateway.yaml
gateway_url="http://model-gateway.${namespace}.svc.cluster.local:8081"

kc() { kubectl ${KUBE_CONTEXT:+--context "$KUBE_CONTEXT"} -n "$namespace" "$@"; }

require_command() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "required command is missing: $1" >&2
        exit 1
    }
}

# Same as scripts/run-agent-controller-k8s.sh: the cluster's containerd is the node's own, so a podman image has to be imported into it.
load_image() {
    image=$1
    archive=$2
    podman save --format oci-archive -o "$archive" "$image"
    sudo ctr -n k8s.io images import "$archive"
    digest=$(sudo ctr -n k8s.io images ls | awk -v image="$image" '$1 == image {print $3; exit}')
    case "$digest" in
        sha256:*) ;;
        *) echo "could not resolve imported image digest for $image" >&2; exit 1 ;;
    esac
    rm -f "$archive"
}

# The manifest names the published image and lets the node pull it; the dev-stack image is local, so it is named and never pulled.
render_manifest() {
    sed -e "s#image: docker.io/anatolse/entegit:model-gateway#image: $gateway_image#" \
        -e 's#imagePullPolicy: IfNotPresent#imagePullPolicy: Never#' "$manifest"
}

secret_exists() { kc get secret "$1" >/dev/null 2>&1; }

new_token() { head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'; }

up() {
    require_command podman
    require_command kubectl
    require_command sudo
    require_command ctr

    if [ "${SKIP_MIGRATE:-0}" != 1 ]; then
        sh "${MODEL_GATEWAY_MIGRATE_SCRIPT:-$repo_root/scripts/migrate.sh}"
    fi

    (cd "$repo_root" && podman build --pull=never -f Dockerfile --target runtime-model-gateway -t "$gateway_image" .)
    # Same as scripts/run-agent-controller-k8s.sh: the save/import archive must
    # not land on the usrquota'd /tmp tmpfs, whose per-user allowance unrelated
    # files may already hold. Real disk instead: the runtime directory
    # redeploy.sh exports, /var/tmp standalone, APP_IMAGE_ARCHIVE_DIR override.
    # Pinned by tests/redeploy_archive_paths.sh.
    archive_dir=${APP_IMAGE_ARCHIVE_DIR:-${APP_RUNTIME_DIR:-/var/tmp}}
    mkdir -p "$archive_dir"
    load_image "$gateway_image" "$archive_dir/model-gateway.oci"

    node_ip=$(kc get node -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}')
    # A Secret that is already there stays unless the caller says what to put in it.
    if secret_exists model-gateway-runtime && [ -z "${GATEWAY_DATABASE_URL:-}${GATEWAY_VAULT_ADDR:-}${GATEWAY_VAULT_TOKEN:-}${GATEWAY_VAULT_KEY_NAME:-}" ]; then
        echo "keeping the existing Secret model-gateway-runtime"
    else
        kc create secret generic model-gateway-runtime \
            --from-literal=database-url="${GATEWAY_DATABASE_URL:-postgres://platform:platform@${node_ip}:5432/platform}" \
            --from-literal=vault-addr="${GATEWAY_VAULT_ADDR:-http://${node_ip}:8200}" \
            --from-literal=vault-token="${GATEWAY_VAULT_TOKEN:-platform-dev-root-token}" \
            --from-literal=vault-key-name="${GATEWAY_VAULT_KEY_NAME:-platform-secrets-kek}" \
            --dry-run=client -o yaml | kc apply -f -
    fi
    # The token the control plane (the platform server) presents to the gateway. Made once; the server is given the same value.
    if secret_exists model-gateway-control-plane && [ "${ROTATE_SERVICE_TOKEN:-0}" != 1 ]; then
        echo "keeping the existing Secret model-gateway-control-plane"
    else
        kc create secret generic model-gateway-control-plane --from-literal=token="$(new_token)" \
            --dry-run=client -o yaml | kc apply -f -
    fi

    render_manifest | kc apply -f -
    # Applying the objects does not replace running pods, and a rebuilt :dev image has the same tag.
    kc rollout restart deployment/model-gateway
    if ! kc rollout status deployment/model-gateway --timeout=180s; then
        echo "the gateway did not become ready; its pods and their log:" >&2
        kc get pods -l app.kubernetes.io/name=model-gateway -o wide >&2 || true
        kc logs -l app.kubernetes.io/name=model-gateway --tail=30 >&2 || true
        echo "readiness needs the database: check GATEWAY_DATABASE_URL is reachable from the pod network (node address ${node_ip})." >&2
        exit 1
    fi
    kc get pods -l app.kubernetes.io/name=model-gateway -o wide

    cat <<NEXT

The gateway is ready at $gateway_url

Next:
  1. Models page: put the provider's key into the platform's key registry and point the provider at it. A key kept in a Kubernetes Secret is
     not admitted. The deployment row then says "Gateway admits calls".
  2. Tell the controller where the gateway is, then run scripts/run-agent-controller-k8s.sh as you do now:
       export APP_MODEL_GATEWAY_URL=$gateway_url
  3. Only for the model checks of the Models page, give the server the same address and this token:
       export APP_MODEL_GATEWAY_URL=<an address of the gateway the server can reach>
       export APP_GATEWAY_SERVICE_TOKEN=\$(kubectl -n $namespace get secret model-gateway-control-plane -o jsonpath='{.data.token}' | base64 -d)
NEXT
}

down() {
    require_command kubectl
    render_manifest | kc delete -f - --ignore-not-found
    if [ "${PURGE_SECRETS:-0}" = 1 ]; then
        kc delete secret model-gateway-runtime model-gateway-control-plane --ignore-not-found
    fi
}

status() {
    require_command kubectl
    kc get deployment model-gateway 2>&1 || true
    kc get pods -l app.kubernetes.io/name=model-gateway -o wide 2>&1 || true
    printf 'Secret model-gateway-runtime: '; if secret_exists model-gateway-runtime; then echo present; else echo MISSING; fi
    printf 'Secret model-gateway-control-plane: '; if secret_exists model-gateway-control-plane; then echo present; else echo MISSING; fi
    printf 'the controller was told the gateway is at: '
    url=$(kc get configmap agent-controller-config -o jsonpath='{.data.model-gateway-url}' 2>/dev/null || true)
    if [ -n "$url" ]; then echo "$url"; else echo "(nothing: its Jobs call the provider directly)"; fi
}

# REQ-MGW-008: for a run in shadow mode, each call the gateway watched against the worker's own report of it, and the ledger count beside it.
report() {
    require_command kubectl
    run=${1:-}
    case "$run" in
        "") run_filter="(SELECT agent_run_id FROM model_gateway_usage_observation ORDER BY observed_at DESC LIMIT 1)" ;;
        *[!0-9a-fA-F-]*) echo "not a run id: $run" >&2; exit 2 ;;
        *) [ "${#run}" -eq 36 ] || { echo "not a run id: $run" >&2; exit 2; }; run_filter="'$run'" ;;
    esac
    psql_run() { kc exec deploy/postgres -- psql -U "${POSTGRES_USER:-platform}" -d "${POSTGRES_DB:-platform}" -v ON_ERROR_STOP=1 -P pager=off "$@"; }
    echo "== each call the gateway watched: what it saw against what the worker reported"
    psql_run -c "SELECT o.request_key, o.comparison, o.observed_input_tokens AS gateway_in, o.worker_input_tokens AS worker_in, o.observed_output_tokens AS gateway_out, o.worker_output_tokens AS worker_out, o.gateway_outcome FROM model_gateway_usage_observation o WHERE o.agent_run_id = $run_filter ORDER BY o.observed_at"
    echo "== the ledger holds each call once: its rows against the calls observed"
    psql_run -c "SELECT (SELECT count(*) FROM deployment_token_usage_event WHERE agent_run_id = $run_filter) AS ledger_rows, (SELECT count(DISTINCT request_key) FROM deployment_token_usage_event WHERE agent_run_id = $run_filter) AS distinct_keys, (SELECT count(*) FROM model_gateway_usage_observation WHERE agent_run_id = $run_filter) AS observed_calls"
    echo "== all observations by result"
    psql_run -c "SELECT comparison, count(*) FROM model_gateway_usage_observation GROUP BY 1 ORDER BY 1"
}

case "${1:-up}" in
    up) up ;;
    down) down ;;
    status) status ;;
    report) report "${2:-}" ;;
    *) echo "usage: $0 [up|down|status|report [run-id]]" >&2; exit 2 ;;
esac
