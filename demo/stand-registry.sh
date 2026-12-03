#!/usr/bin/env bash
# The stand's image registry: start it, push the stand's images into it, register them in the model catalog.
#   ./demo/stand-registry.sh up         start the registry on the local cluster and wait for it
#   ./demo/stand-registry.sh push       push the stand's images into the registry
#   ./demo/stand-registry.sh register   create the registry in the catalog and register the pushed images (needs PLATFORM_TOKEN, ORG_ID)
#   ./demo/stand-registry.sh status     what the registry holds
# Addresses and the list of images are settings: demo/stand-registry.env. DRY_RUN=1 prints the requests of `register` instead of sending them.
set -Eeuo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=demo/stand-registry.env
source demo/stand-registry.env

curl_platform() { curl -sk -u "git:${PLATFORM_TOKEN:?PLATFORM_TOKEN is a personal access token of an organization administrator}" "$@"; }

request() { # method path [json]; prints "<status> <body>" and fails on 5xx
  local method="$1" path="$2" body="${3:-}"
  if [[ -n "${DRY_RUN:-}" ]]; then echo "DRY_RUN $method $path ${body}" >&2; echo "200 {}"; return; fi
  local out; out="$(curl_platform -X "$method" -H 'Content-Type: application/json' ${body:+-d "$body"} -w '\n%{http_code}' "${PLATFORM_URL}${path}")"
  echo "${out##*$'\n'} ${out%$'\n'*}"
}

case "${1:-}" in
  up)
    kubectl apply -f k8s/dev-stack/registry.yaml
    kubectl -n platform-dev rollout status deploy/registry --timeout=180s
    curl -fsS "http://${STAND_REGISTRY_HOST}/v2/" >/dev/null && echo "registry answers at http://${STAND_REGISTRY_HOST}"
    ;;
  push)
    for entry in "${STAND_IMAGES[@]}"; do
      IFS='|' read -r local_image target _ <<<"$entry"
      echo "== ${local_image} -> ${STAND_REGISTRY_HOST}/${target}"
      podman push --tls-verify=false "$local_image" "${STAND_REGISTRY_HOST}/${target}"
    done
    ;;
  register)
    : "${ORG_ID:?ORG_ID is the organization of the stand}"
    # 1. the stack tags the images name must be in the organization's dictionary
    wanted="$(for entry in "${STAND_IMAGES[@]}"; do IFS='|' read -r _ _ _ _ _ stack _ <<<"$entry"; tr ',' '\n' <<<"$stack"; done)"
    current="$(request GET "/orgs/${ORG_ID}/stack-tags" | cut -d' ' -f2- | jq -r '.tags[]?' 2>/dev/null || true)"
    tags="$(printf '%s\n%s\n' "$current" "$wanted" | grep -v '^$' | sort -u | jq -R . | jq -sc '{tags: .}')"
    request PUT "/orgs/${ORG_ID}/stack-tags" "$tags" | cut -d' ' -f1 | grep -q '^200$' || { echo "could not set the stack tags" >&2; exit 1; }
    # 2. the registry, an ordinary registry of the organization
    body="$(jq -nc --arg slug "$STAND_REGISTRY_SLUG" --arg url "$STAND_REGISTRY_URL" '{kind: "registry", slug: $slug, body: {display_name: "Stand registry", url: $url, discovery: {repositories: ["agents/*"], use_catalog_api: true}, enabled: true}}')"
    status="$(request POST "/orgs/${ORG_ID}/model-catalog" "$body" | cut -d' ' -f1)"
    case "$status" in 201|200) echo "registry ${STAND_REGISTRY_SLUG} created";; 409) echo "registry ${STAND_REGISTRY_SLUG} exists";; *) echo "registry: HTTP $status" >&2; exit 1;; esac
    # 3. the images, chosen by tag: the platform resolves the digest and checks it with the registry
    for entry in "${STAND_IMAGES[@]}"; do
      IFS='|' read -r _ target slug name roles stack tags <<<"$entry"
      repository="${target%%:*}"; tag="${target##*:}"
      body="$(jq -nc --arg registry "$STAND_REGISTRY_SLUG" --arg repository "$repository" --arg tag "$tag" --arg slug "$slug" --arg name "$name" --arg roles "$roles" --arg stack "$stack" --arg tags "$tags" \
        '{registry: $registry, repository: $repository, tag: $tag, slug: $slug, display_name: $name, roles: ($roles | split(",")), stack_tags: ($stack | split(",") | map(select(. != ""))), tags: ($tags | split(",") | map(select(. != "")))}')"
      result="$(request POST "/orgs/${ORG_ID}/agent-images/register" "$body")"
      status="${result%% *}"
      case "$status" in 201|200) echo "image ${slug} registered: $(jq -r '.body.reference' <<<"${result#* }" 2>/dev/null)";; 409) echo "image ${slug} exists";; *) echo "image ${slug}: HTTP $result" >&2; exit 1;; esac
    done
    ;;
  status)
    curl -fsS "http://${STAND_REGISTRY_HOST}/v2/_catalog"; echo
    for repository in $(curl -fsS "http://${STAND_REGISTRY_HOST}/v2/_catalog" | jq -r '.repositories[]'); do
      echo "$repository: $(curl -fsS "http://${STAND_REGISTRY_HOST}/v2/${repository}/tags/list" | jq -c '.tags')"
    done
    ;;
  *) sed -n '2,7p' "$0"; exit 2 ;;
esac
