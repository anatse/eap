#!/bin/sh
# Resolve the control-plane credential only for a server explicitly configured to use the gateway.
set -eu

if [ -n "${APP_MODEL_GATEWAY_URL:-}" ]; then
    if [ -z "${APP_GATEWAY_SERVICE_TOKEN:-}" ]; then
        gateway_namespace=${MODEL_GATEWAY_NAMESPACE:-platform-dev}
        if [ -n "${KUBE_CONTEXT:-}" ]; then
            gateway_token_encoded=$(kubectl --context "$KUBE_CONTEXT" -n "$gateway_namespace" get secret model-gateway-control-plane -o jsonpath='{.data.token}' 2>/dev/null) || {
                echo "cannot read model-gateway-control-plane; provide APP_GATEWAY_SERVICE_TOKEN or check Kubernetes access" >&2
                exit 1
            }
        else
            gateway_token_encoded=$(kubectl -n "$gateway_namespace" get secret model-gateway-control-plane -o jsonpath='{.data.token}' 2>/dev/null) || {
                echo "cannot read model-gateway-control-plane; provide APP_GATEWAY_SERVICE_TOKEN or check Kubernetes access" >&2
                exit 1
            }
        fi
        APP_GATEWAY_SERVICE_TOKEN=$(printf '%s' "$gateway_token_encoded" | base64 -d) || {
            echo "model-gateway-control-plane has an invalid token encoding" >&2
            exit 1
        }
        if [ -z "$APP_GATEWAY_SERVICE_TOKEN" ]; then
            echo "model-gateway-control-plane has an empty token" >&2
            exit 1
        fi
    fi
    export APP_MODEL_GATEWAY_URL APP_GATEWAY_SERVICE_TOKEN
fi

exec "$@"
