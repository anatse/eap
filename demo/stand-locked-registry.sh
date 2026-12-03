#!/usr/bin/env bash
# A second registry for the stand, one that asks for a password (`registry-pull-secret` 2.1, REQ-ARI-008): the live check that a managed Job pulls
# its image with the credentials of the registry of that image. The stand's own registry (demo/stand-registry.sh) stays anonymous.
#   ./demo/stand-locked-registry.sh up         start the registry (podman, 127.0.0.1:5001, htpasswd) and wait for it
#   ./demo/stand-locked-registry.sh push       build a marker image on the worker image and push it with the password
#   PLATFORM_TOKEN=<PAT> ORG_ID=<org> ./demo/stand-locked-registry.sh register
#                                              the password as a platform secret, the registry with it, the image chosen by tag, the profile
#                                              and its (disabled) runtime -- through demo/stand-live-image-run.sh
#   ./demo/stand-locked-registry.sh down       remove the registry
# The user and the password are the documented fixture credential of the platform's registry tests (never a real one); the registry listens on
# 127.0.0.1 only.
set -Eeuo pipefail
cd "$(dirname "$0")/.."
LOCKED_NAME="${LOCKED_NAME:-egp-locked-registry}"
LOCKED_PORT="${LOCKED_PORT:-5001}"
LOCKED_USER="${LOCKED_USER:-puller}"
LOCKED_PASSWORD="${LOCKED_PASSWORD:-secret-pw}"
# bcrypt of "secret-pw" for the user "puller" (apps/server/src/oci_registry.rs, the test fixture)
LOCKED_HTPASSWD="${LOCKED_HTPASSWD:-puller:\$2b\$05\$13HvDYx.X//DxOVtGcKc2.kbQutKIT3DYHROe.rU.GOKiLLxjdCGW}"
LOCKED_HOST="localhost:${LOCKED_PORT}"
BASE_IMAGE="${BASE_IMAGE:-localhost/enterprise-git-platform/managed-agent-worker:dev}"
SECRET_NAME="${SECRET_NAME:-locked-registry-pull}"
PLATFORM_URL="${PLATFORM_URL:-https://127.0.0.1:8080}"

case "${1:-}" in
  up)
    dir="$(mktemp -d)"; printf '%s\n' "$LOCKED_HTPASSWD" > "$dir/htpasswd"
    podman rm -f "$LOCKED_NAME" >/dev/null 2>&1 || true
    podman run -d --name "$LOCKED_NAME" -p "127.0.0.1:${LOCKED_PORT}:5000" -v "$dir:/auth:Z" \
      -e REGISTRY_AUTH=htpasswd -e REGISTRY_AUTH_HTPASSWD_REALM=stand -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd \
      -e REGISTRY_STORAGE_DELETE_ENABLED=true docker.io/library/registry:2 >/dev/null
    for _ in $(seq 1 50); do
      code="$(curl -s -o /dev/null -w '%{http_code}' "http://${LOCKED_HOST}/v2/" || true)"
      [ "$code" = 401 ] && { echo "locked registry answers 401 without a password at http://${LOCKED_HOST}"; exit 0; }
      sleep 0.2
    done
    echo "the locked registry did not come up (last status $code)" >&2; exit 1
    ;;
  push)
    work="$(mktemp -d)"
    printf 'FROM %s\nLABEL org.egp.stand-image="locked-demo-1"\nENV STAND_IMAGE_MARKER=locked-demo-1\n' "$BASE_IMAGE" > "$work/Containerfile"
    podman build -q -f "$work/Containerfile" -t localhost/egp-stand/locked-demo:1.0 "$work"
    podman push --tls-verify=false --creds "${LOCKED_USER}:${LOCKED_PASSWORD}" localhost/egp-stand/locked-demo:1.0 "${LOCKED_HOST}/agents/locked-demo:1.0"
    curl -fsS -u "${LOCKED_USER}:${LOCKED_PASSWORD}" "http://${LOCKED_HOST}/v2/_catalog"; echo
    ;;
  register)
    : "${ORG_ID:?ORG_ID is the organization of the stand}"
    auth=(-sk -u "git:${PLATFORM_TOKEN:?PLATFORM_TOKEN is a personal access token of an organization administrator}" -H 'Content-Type: application/json')
    put_status="$(curl "${auth[@]}" -o /dev/null -w '%{http_code}' -X PUT -d "$(jq -nc --arg v "${LOCKED_USER}:${LOCKED_PASSWORD}" '{value: $v}')" "${PLATFORM_URL}/orgs/${ORG_ID}/model-catalog-secrets/${SECRET_NAME}")"
    [ "$put_status" = 200 ] || { echo "could not store the secret ${SECRET_NAME}: HTTP $put_status" >&2; exit 1; }
    body="$(jq -nc --arg url "http://${LOCKED_HOST}" --arg secret "$SECRET_NAME" '{kind: "registry", slug: "locked", body: {display_name: "Locked registry (stand)", url: $url, secret_ref: {store: "platform", name: $secret, version: 1}, discovery: {repositories: ["agents/*"], use_catalog_api: true}, enabled: true}}')"
    code="$(curl "${auth[@]}" -o /dev/null -w '%{http_code}' -X POST -d "$body" "${PLATFORM_URL}/orgs/${ORG_ID}/model-catalog")"
    case "$code" in 201|200) echo "registry locked created";; 409) echo "registry locked exists";; *) echo "registry locked: HTTP $code" >&2; exit 1;; esac
    STAND_REGISTRY_SLUG=locked IMAGE_REPOSITORY=agents/locked-demo IMAGE_TAG=1.0 IMAGE_SLUG=locked-demo STACK_TAG=locked-demo NEW_PROFILE=locked-demo-coding \
      ./demo/stand-live-image-run.sh
    ;;
  down)
    podman rm -f "$LOCKED_NAME"
    ;;
  *) sed -n '2,12p' "$0"; exit 2 ;;
esac
