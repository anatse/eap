#!/bin/sh
set -eu

namespace=${AGENT_CONTROLLER_NAMESPACE:-platform-dev}
controller_image=${AGENT_CONTROLLER_IMAGE:-localhost/enterprise-git-platform/agent-controller:dev}
worker_image=${AGENT_WORKER_IMAGE:-localhost/enterprise-git-platform/managed-agent-worker:dev}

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
            image_name=${image%@*}
            base_image=${image_name%:*}
            sudo ctr -n k8s.io images tag --force "$image" "$base_image@$digest" >/dev/null
            ;;
        *) echo "could not resolve imported image digest for $image" >&2; exit 1 ;;
    esac
    rm -f "$archive"
}

up() {
    # The controller's PAT is issued and renewed here, not by hand: apps/server/src/bin/controller_token.rs keeps the current
    # token while it has plenty of life left and otherwise issues a new one for the same subject. A revoked token stops the
    # script, because revoking is a human decision. APP_CONTROLLER_TOKEN_REFRESH=0 uses APP_AGENT_CONTROLLER_TOKEN as given.
    if [ "${APP_CONTROLLER_TOKEN_REFRESH:-1}" != "0" ]; then
        require_command cargo
        cargo build --release -p server --bin controller_token
        refreshed=$("${CARGO_TARGET_DIR:-target}/release/controller_token") || {
            echo "could not issue or renew the controller PAT; see the controller-token message above" >&2
            exit 1
        }
        [ -n "$refreshed" ] || { echo "controller-token printed no token" >&2; exit 1; }
        APP_AGENT_CONTROLLER_TOKEN=$refreshed
        export APP_AGENT_CONTROLLER_TOKEN
    fi
    : "${APP_AGENT_CONTROLLER_TOKEN:?APP_AGENT_CONTROLLER_TOKEN is required}"
    : "${APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL:?APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL is required}"
    [ "${#APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL}" -ge 32 ] || {
        echo "APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL must contain at least 32 bytes" >&2
        exit 1
    }
    : "${APP_WORKER_REPOSITORY_URL:?APP_WORKER_REPOSITORY_URL is required}"
    : "${APP_WORKER_MODEL_URL:?APP_WORKER_MODEL_URL is required}"
    worker_model_id=${APP_WORKER_MODEL_ID:-qwen2.5-coder:1.5b-instruct}
    : "${APP_WORKER_MODEL_API_KEY:?APP_WORKER_MODEL_API_KEY is required}"
    : "${APP_WORKER_CHECK_COMMAND:?APP_WORKER_CHECK_COMMAND is required}"
    require_command podman
    require_command kubectl
    require_command sudo
    require_command ctr
    require_command jq

    podman build --pull=never -f Dockerfile --target runtime-controller -t "$controller_image" .
    podman build --pull=never -f Dockerfile --target runtime-managed-agent-worker -t "$worker_image" .

    # The save/import archives are gigabyte-scale (the worker image carries its
    # warm cargo target: 2.7G as an OCI archive) and /tmp on the dev host is a
    # usrquota'd tmpfs -- systemd sets a per-user hard quota (12.1G here), so a
    # deploy died with EDQUOT "disk quota exceeded" twice on 2026-11-23 while
    # unrelated files legitimately held most of the allowance. Archives go to
    # real disk instead: the runtime directory redeploy.sh always exports,
    # /var/tmp for a standalone run, APP_IMAGE_ARCHIVE_DIR to override both.
    # Pinned by tests/redeploy_archive_paths.sh.
    archive_dir=${APP_IMAGE_ARCHIVE_DIR:-${APP_RUNTIME_DIR:-/var/tmp}}
    mkdir -p "$archive_dir"
    load_image "$controller_image" "$archive_dir/agent-controller.oci"
    load_image "$worker_image" "$archive_dir/managed-agent-worker.oci"

    node_ip=$(kubectl get node -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}')
    worker_base_url=${APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL:-https://${node_ip}:8080}
    controller_kafka_brokers=${APP_AGENT_CONTROLLER_KAFKA_BROKERS:-redpanda-internal.${namespace}.svc.cluster.local:19092}
    worker_digest=$(sudo ctr -n k8s.io images ls | awk -v image="$worker_image" '$1 == image {print $3; exit}')
    case "$worker_digest" in
        sha256:*) ;;
        *) echo "could not resolve imported worker image digest for $worker_image" >&2; exit 1 ;;
    esac
    worker_image_base=${worker_image%:*}

    worker_capabilities=${AGENT_WORKER_CAPABILITIES:-mvp,managed-agent-execution}
    worker_capabilities_json=$(printf '%s' "$worker_capabilities" | jq -Rc 'split(",") | map(gsub("^[[:space:]]+|[[:space:]]+$"; "")) | map(select(length > 0))')
    profile_catalog=$(jq -cn \
        --arg image "$worker_image_base@$worker_digest" \
        --argjson capabilities "$worker_capabilities_json" \
        --arg model_url "$APP_WORKER_MODEL_URL" \
        --arg model_id "$worker_model_id" \
        '{
          profiles:[
            {
              id:"openai-compatible-coding-worker",
              version:1,
              ready:true,
              capabilities:$capabilities,
              allowed_tools:[],
              isolation:"standard",
              image_digest:$image,
              service_account:"managed-agent-worker",
              cpu_limit:"2",
              memory_limit:"8Gi",
              deadline_seconds:1800
            },
            {
              id:"openai-compatible-explore-worker",
              version:1,
              ready:true,
              capabilities:($capabilities + ["explore", "read-only"] | unique),
              allowed_tools:[],
              isolation:"standard",
              image_digest:$image,
              service_account:"managed-agent-worker",
              cpu_limit:"1",
              memory_limit:"4Gi",
              deadline_seconds:900
            }
          ],
          deployments:[{
            id:"qwen-coder",
            version:1,
            provider:"openai-compatible",
            model_id:$model_id,
            base_url:$model_url,
            compatibility_profile:"ollama-json-content-v1",
            credential_ref:{store:"kubernetes",name:"agent-worker-model-credentials",version:1},
            capabilities:["tool_calling","streaming"],
            ready:true,
            max_concurrency:1
          },
          {
            id:"qwen-explorer",
            version:1,
            provider:"openai-compatible",
            model_id:$model_id,
            base_url:$model_url,
            compatibility_profile:"ollama-json-content-v1",
            credential_ref:{store:"kubernetes",name:"agent-worker-model-credentials",version:1},
            capabilities:["tool_calling", "streaming"],
            skills:{max_chars:4000, form:"json-call"},
            ready:true,
            max_concurrency:1
          }],
          runtimes:[
            {
              profile_id:"openai-compatible-coding-worker",
              profile_version:1,
              role:"coding",
              deployment_id:"qwen-coder",
              deployment_version:1,
              priority:100,
              max_concurrency:1,
              allowed_networks:["platform-api","model-endpoint"]
            },
            {
              profile_id:"openai-compatible-explore-worker",
              profile_version:1,
              role:"explore",
              deployment_id:"qwen-explorer",
              deployment_version:1,
              priority:100,
              max_concurrency:1,
              allowed_networks:["platform-api","model-endpoint"]
            }
          ],
          assignments:[]
        }')

    # The local dev API uses a self-signed certificate. Production callers
    # must explicitly set APP_WORKER_TLS_INSECURE=false when using this
    # helper against a trusted endpoint.
    kubectl -n "$namespace" create configmap agent-controller-config \
        --from-literal=worker-platform-base-url="$worker_base_url" \
        --from-literal=kafka-brokers="$controller_kafka_brokers" \
        --from-literal=worker-repository-url="$APP_WORKER_REPOSITORY_URL" \
        --from-literal=worker-base-ref="${APP_WORKER_BASE_REF:-master}" \
        --from-literal=worker-model-url="$APP_WORKER_MODEL_URL" \
        --from-literal=worker-model-id="$worker_model_id" \
        --from-literal=worker-model-tool-call-mode="${APP_WORKER_MODEL_TOOL_CALL_MODE:-standard}" \
        --from-literal=worker-model-secret-name=agent-worker-model-credentials \
        --from-literal=model-gateway-url="${APP_MODEL_GATEWAY_URL:-}" \
        --from-literal=worker-model-secret-key=api_key \
        --from-literal=worker-task-prompt="${APP_WORKER_TASK_PROMPT:-}" \
        --from-literal=worker-test-postgres-repositories="${APP_WORKER_TEST_POSTGRES_REPOSITORIES:-}" \
        --from-literal=worker-test-postgres-image="${APP_WORKER_TEST_POSTGRES_IMAGE:-}" \
        --from-literal=worker-check-command="$APP_WORKER_CHECK_COMMAND" \
        --from-literal=worker-compile-check-command="${APP_WORKER_COMPILE_CHECK_COMMAND:-}" \
        --from-literal=worker-allowed-commands="${APP_WORKER_ALLOWED_COMMANDS:-cargo,git}" \
        --from-literal=worker-command-timeout-seconds="${APP_WORKER_COMMAND_TIMEOUT_SECONDS:-300}" \
        --from-literal=worker-tls-insecure="${APP_WORKER_TLS_INSECURE:-true}" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl -n "$namespace" create configmap agent-controller-profile-catalog \
        --from-literal=profiles.json="$profile_catalog" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl -n "$namespace" create secret generic agent-controller-token \
        --from-literal=token="$APP_AGENT_CONTROLLER_TOKEN" \
        --from-literal=controller-credential="$APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl -n "$namespace" create secret generic agent-worker-model-credentials \
        --from-literal=api_key="$APP_WORKER_MODEL_API_KEY" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl apply -f k8s/dev-stack/agent-controller.yaml
    # ConfigMap and Secret values are consumed as container environment
    # variables. Applying their objects alone does not update a live pod, so
    # always roll the controller before reporting this deployment as ready.
    kubectl -n "$namespace" rollout restart deployment/agent-controller
    kubectl -n "$namespace" rollout status deployment/agent-controller --timeout=180s
    kubectl -n "$namespace" get pods -l app.kubernetes.io/name=agent-controller -o wide
}

down() {
    require_command kubectl
    kubectl delete -f k8s/dev-stack/agent-controller.yaml --ignore-not-found
    kubectl -n "$namespace" delete configmap agent-controller-config agent-controller-profile-catalog --ignore-not-found
    kubectl -n "$namespace" delete secret agent-controller-token agent-worker-model-credentials --ignore-not-found
}

case "${1:-up}" in
    up) up ;;
    down) down ;;
    *) echo "usage: $0 [up|down]" >&2; exit 2 ;;
esac
