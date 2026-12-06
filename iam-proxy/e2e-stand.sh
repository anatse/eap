#!/bin/sh
# Task 1.1 e2e stand: oauth2-proxy (iam-proxy) against the live dogfood
# Keycloak (:8081) and backend (:8080), container on the host network.
# Run from the repository root:   sh iam-proxy/e2e-stand.sh
# Requires podman and the already-running dev stand (scripts/redeploy.sh).
set -eu

cd "$(dirname "$0")/.."

# The Keycloak realm must carry the platform-bff client (task 1.2's
# realm-export.json change, or added by hand on the live stand):
# confidential, PKCE S256, redirect http://127.0.0.1:4180/oauth2/callback,
# default scopes [platform-api-audience, basic], an email claim mapper
# (oauth2-proxy refuses a session without an email).

podman rm -f iam-proxy >/dev/null 2>&1 || true
exec podman run -d --name iam-proxy --network host \
    -v ./iam-proxy/oauth2-proxy.cfg:/oauth2-proxy.cfg:ro,Z \
    -v ./iam-proxy/alpha-config.yaml:/alpha-config.yaml:ro,Z \
    quay.io/oauth2-proxy/oauth2-proxy:v7.9.0 \
    --config /oauth2-proxy.cfg --alpha-config /alpha-config.yaml \

