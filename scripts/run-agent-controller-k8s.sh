#!/bin/sh
set -eu

namespace=${AGENT_CONTROLLER_NAMESPACE:-platform-dev}
controller_image=${AGENT_CONTROLLER_IMAGE:-localhost/enterprise-git-platform/agent-controller:dev}
worker_image=${AGENT_WORKER_IMAGE:-localhost/egp-continuity-worker:live}

require_command() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "required command is missing: $1" >&2
        exit 1
    }
}

load_image() {
    image=$1
    archive=$2
    podman save --format oci-archive -o "$archive" "$image"
    sudo ctr -n k8s.io images import "$archive"
    digest=$(sudo ctr -n k8s.io images ls | awk -v image="$image" '$1 == image {print $3; exit}')
    case "$digest" in
        sha256:*)
            base_image=${image%@*}
            sudo ctr -n k8s.io images tag --force "$image" "${image%@*}@${digest}" >/dev/null
            sudo ctr -n k8s.io images tag --force "$image" "$base_image@$digest" >/dev/null
            ;;
        *) echo "could not resolve imported image digest for $image" >&2; exit 1 ;;
    esac
    rm -f "$archive"
}

up() {
    : "${APP_AGENT_CONTROLLER_TOKEN:?APP_AGENT_CONTROLLER_TOKEN is required}"
    require_command cargo
    require_command podman
    require_command kubectl
    require_command sudo
    require_command ctr
    require_command jq

    cargo build --release -p agent-controller
    podman build --pull=never -f apps/agent-controller/Containerfile -t "$controller_image" target/release
    podman build --pull=never -f demo/continuity-worker/Containerfile -t "$worker_image" demo/continuity-worker

    load_image "$controller_image" /tmp/agent-controller.oci
    load_image "$worker_image" /tmp/managed-agent-worker.oci

    node_ip=$(kubectl get node -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}')
    worker_base_url=${APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL:-https://${node_ip}:8080}
    worker_digest=$(sudo ctr -n k8s.io images ls | awk -v image="$worker_image" '$1 == image {print $3; exit}')
    case "$worker_digest" in
        sha256:*) ;;
        *) echo "could not resolve imported worker image digest for $worker_image" >&2; exit 1 ;;
    esac

    worker_capabilities=${AGENT_WORKER_CAPABILITIES:-mvp,managed-agent-execution}
    worker_capabilities_json=$(printf '%s' "$worker_capabilities" | jq -Rc 'split(",") | map(gsub("^\\s+|\\s+$"; "")) | map(select(length > 0))')
    profile_catalog=$(jq -cn --arg image "${worker_image%@*}@${worker_digest}" --argjson capabilities "$worker_capabilities_json" \
        '{profiles:[{id:"continuity-worker",version:1,ready:true,capabilities:$capabilities,allowed_tools:[],isolation:"standard",image_digest:$image,service_account:"managed-agent-worker",cpu_limit:"250m",memory_limit:"256Mi",deadline_seconds:300}]}')

    kubectl -n "$namespace" create configmap agent-controller-config \
        --from-literal=worker-platform-base-url="$worker_base_url" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl -n "$namespace" create configmap agent-controller-profile-catalog \
        --from-literal=profiles.json="$profile_catalog" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl -n "$namespace" create secret generic agent-controller-token \
        --from-literal=token="$APP_AGENT_CONTROLLER_TOKEN" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl apply -f k8s/dev-stack/agent-controller.yaml
    kubectl -n "$namespace" rollout status deployment/agent-controller --timeout=180s
    kubectl -n "$namespace" get pods -l app.kubernetes.io/name=agent-controller -o wide
}

down() {
    require_command kubectl
    kubectl delete -f k8s/dev-stack/agent-controller.yaml --ignore-not-found
    kubectl -n "$namespace" delete configmap agent-controller-config agent-controller-profile-catalog --ignore-not-found
    kubectl -n "$namespace" delete secret agent-controller-token --ignore-not-found
}

case "${1:-up}" in
    up) up ;;
    down) down ;;
    *) echo "usage: $0 [up|down]" >&2; exit 2 ;;
esac
