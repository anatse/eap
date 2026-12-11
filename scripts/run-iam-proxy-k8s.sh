#!/bin/sh
# iam-proxy in the k8s dev-stack: oauth2-proxy (auth-only, 127.0.0.1:4180)
# and the browser-facing web layer (nginx, TLS, listens on
# 127.0.0.1:$IAM_PROXY_PUBLIC_PORT, default 5173). Runs the repo files in
# iam-proxy/ as the single source of truth: configs are rendered into a
# ConfigMap each `up`, so a committed change deploys by rerunning the
# script (or `scripts/redeploy.sh up iam-proxy`).
#
# Port note: 5173 must be FREE for the web layer to bind. In dogfood the
# Vite dev server moves to 5174 (the person restarts web; design.md §9).
# It runs over TLS by default; a plain-HTTP Vite needs the explicit override
# IAM_PROXY_SPA_UPSTREAM=http://127.0.0.1:5174.
#   env -u VITE_API_BASE_URL VITE_DEV_HTTPS=true VITE_API_PROXY_TARGET=https://127.0.0.1:8080 \
#     npm run dev -- --port 5174 --host 127.0.0.1
# The Keycloak client already whitelists both stand callbacks
# (https://127.0.0.1:5173 and https://127.0.0.1:4443).
#
# Usage: scripts/run-iam-proxy-k8s.sh up | down | status
# Environment: IAM_PROXY_PUBLIC_PORT (default 5173),
#              IAM_PROXY_SPA_UPSTREAM (default https://127.0.0.1:5174),
#              IAM_PROXY_TLS_DIR (default /var/lib/platform-dev-stack/iam-proxy/tls),
#              IAM_PROXY_OAUTH2PROXY_IMAGE, IAM_PROXY_NGINX_IMAGE
set -eu

namespace=${IAM_PROXY_NAMESPACE:-platform-dev}
oauth2_image=${IAM_PROXY_OAUTH2PROXY_IMAGE:-quay.io/oauth2-proxy/oauth2-proxy:v7.9.0}
nginx_image=${IAM_PROXY_NGINX_IMAGE:-docker.io/library/nginx:1.27-alpine}
public_port=${IAM_PROXY_PUBLIC_PORT:-5173}
spa_upstream=${IAM_PROXY_SPA_UPSTREAM:-https://127.0.0.1:5174}
tls_dir=${IAM_PROXY_TLS_DIR:-/var/lib/platform-dev-stack/iam-proxy/tls}

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
gen_dir=$(mktemp -d /tmp/iam-proxy-config.XXXXXX)
trap 'rm -rf "$gen_dir"' EXIT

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
    sudo ctr -n k8s.io images import "$archive" >/dev/null
    rm -f "$archive"
}

provision_tls() {
    # mkcert certificates for this host's loopback names; the local CA must
    # be in the browser's trust store for cookie_secure to work silently.
    if [ -f "$tls_dir/cert.pem" ] && [ -f "$tls_dir/key.pem" ]; then
        return
    fi
    require_command mkcert
    mkcert -install >/dev/null
    mkdir -p "$gen_dir/tls"
    mkcert -cert-file "$gen_dir/tls/cert.pem" -key-file "$gen_dir/tls/key.pem" 127.0.0.1 localhost ::1
    sudo install -d -m 0750 "$tls_dir"
    sudo install -m 0644 "$gen_dir/tls/cert.pem" "$tls_dir/cert.pem"
    sudo install -m 0600 "$gen_dir/tls/key.pem" "$tls_dir/key.pem"
    echo "tls: provisioned mkcert certificate into $tls_dir"
}

render_configs() {
    # The committed files name the 4443 proof stand; the public port and the
    # SPA upstream are the deployment's knobs. nginx binds the loopback only,
    # matching this stack's loopback-only exposure convention.
    sed "s/:4443/:$public_port/g; s|listen 4443|listen 127.0.0.1:$public_port|; s|http://127.0.0.1:5174|$spa_upstream|" \
        "$root/iam-proxy/oauth2-proxy.cfg" >"$gen_dir/oauth2-proxy.cfg"
    sed "s/:4443/:$public_port/g" "$root/iam-proxy/alpha-config.yaml" >"$gen_dir/alpha-config.yaml"
    sed "s/:4443/:$public_port/g; s|listen 4443|listen 127.0.0.1:$public_port|; s|http://127.0.0.1:5174|$spa_upstream|" \
        "$root/iam-proxy/nginx-stand.conf" >"$gen_dir/nginx.conf"
}

up() {
    require_command podman
    require_command kubectl
    require_command sudo
    provision_tls
    render_configs
    kubectl create configmap iam-proxy-oauth2 --namespace "$namespace" \
        --from-file=oauth2-proxy.cfg="$gen_dir/oauth2-proxy.cfg" \
        --from-file=alpha-config.yaml="$gen_dir/alpha-config.yaml" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl create configmap iam-proxy-web --namespace "$namespace" \
        --from-file=default.conf="$gen_dir/nginx.conf" \
        --dry-run=client -o yaml | kubectl apply -f -
    kubectl apply -f "$root/k8s/dev-stack/iam-proxy.yaml"
    # first run on a node: the images must be in the node's containerd store
    if ! sudo ctr -n k8s.io images ls | grep -q "$oauth2_image"; then
        echo "images: importing $oauth2_image and $nginx_image into the node store"
        load_image "$oauth2_image" "$gen_dir/oauth2-proxy.tar"
        load_image "$nginx_image" "$gen_dir/nginx.tar"
    fi
    # configmap changes do not restart pods by themselves -- every `up`
    # rolls the deployments so rendered config changes always land
    kubectl -n "$namespace" rollout restart deployment/iam-proxy-oauth2 deployment/iam-proxy-web
    kubectl -n "$namespace" rollout status deployment/iam-proxy-oauth2 --timeout=120s
    kubectl -n "$namespace" rollout status deployment/iam-proxy-web --timeout=120s
    # rollout status does not know whether nginx actually BOUND the port (a
    # probe-less pod that exits on bind conflict still counts as rolled out
    # long enough to pass -- found live: the old pod's socket made the new
    # one crashloop while rollout stayed green). Assert the real things:
    # oauth2-proxy's own health on the host loopback, and an unauthenticated
    # /api request being redirected to Keycloak by the web layer.
    code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:4180/ping)
    [ "$code" = "200" ] || {
        echo "iam-proxy: FAILED: oauth2-proxy health answered $code (bind conflict? check kubectl logs deployment/iam-proxy-oauth2)" >&2
        exit 1
    }
    code=$(curl -sk -o /dev/null -w '%{http_code}' "https://127.0.0.1:$public_port/api/")
    [ "$code" = "302" ] || {
        echo "iam-proxy: FAILED: unauthenticated /api/ answered $code, expected the 302 sign-in redirect (auth_request not wired? nginx not bound to $public_port?)" >&2
        exit 1
    }
    echo "iam-proxy: https://127.0.0.1:$public_port (SPA upstream: $spa_upstream)"
}

down() {
    kubectl -n "$namespace" delete deployment/iam-proxy-oauth2 deployment/iam-proxy-web --ignore-not-found
    echo "iam-proxy: deployments removed ($public_port released)"
}

status() {
    kubectl -n "$namespace" get deployment/iam-proxy-oauth2 deployment/iam-proxy-web 2>/dev/null || echo "iam-proxy: not deployed"
}

case "${1:-up}" in
    up) up ;;
    down) down ;;
    status) status ;;
    *) echo "usage: $0 up | down | status" >&2; exit 2 ;;
esac
