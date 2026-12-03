#!/bin/sh
# Loads a controller catalog into the platform's own model catalog
# (model-provider-admin task 1.3). It only ADDS what the platform lacks: an entity
# that already exists is never overwritten (what was set on the models page
# outranks this file), and a difference is listed under "diverged". Since
# agent-images-and-run-journal D17 it never writes a profile: a profile runs an image of
# the catalog, and this file only has an image digest. The profiles of the file, and the
# runtimes whose profile is not in the catalog, are listed under "skipped" with the reason.
# Register the image and make the profile on the models page (or
# demo/stand-live-image-run.sh); the rest loads.
#
#   ORG_ID=<organization uuid> AUTH_HEADER='Authorization: Bearer <token>' \
#     sh scripts/import-agent-catalog.sh [catalog.json]
#
# Without a file the catalog is read from the controller's ConfigMap
# (agent-controller-profile-catalog in $AGENT_CONTROLLER_NAMESPACE, default
# platform-dev; set KUBECTL_CONTEXT to pick the cluster). The caller must be an
# administrator of the organization. For a PAT use
#   AUTH_HEADER="Authorization: Basic $(printf 'git:%s' "$PAT" | base64 -w0)"
set -eu

: "${ORG_ID:?ORG_ID (organization uuid) is required}"
: "${AUTH_HEADER:?AUTH_HEADER (a complete Authorization header) is required}"
platform_url=${PLATFORM_URL:-https://127.0.0.1:8080}
namespace=${AGENT_CONTROLLER_NAMESPACE:-platform-dev}
curl_flags="-sS"
[ "${PLATFORM_INSECURE:-false}" = "true" ] && curl_flags="$curl_flags -k"

if [ "$#" -ge 1 ]; then
    catalog=$(cat "$1")
else
    if [ -n "${KUBECTL_CONTEXT:-}" ]; then
        catalog=$(kubectl --context "$KUBECTL_CONTEXT" -n "$namespace" get configmap agent-controller-profile-catalog -o jsonpath='{.data.profiles\.json}')
    else
        catalog=$(kubectl -n "$namespace" get configmap agent-controller-profile-catalog -o jsonpath='{.data.profiles\.json}')
    fi
fi
[ -n "$catalog" ] || { echo "the catalog is empty" >&2; exit 1; }

response=$(printf '%s' "$catalog" | curl $curl_flags -X POST "$platform_url/orgs/$ORG_ID/model-catalog/import" \
    -H "$AUTH_HEADER" -H 'Content-Type: application/json' --data-binary @- -w '\n%{http_code}')
status=$(printf '%s' "$response" | tail -n 1)
body=$(printf '%s' "$response" | sed '$d')
if [ "$status" != "200" ]; then
    echo "import failed (HTTP $status): $body" >&2
    exit 1
fi
echo "$body"
