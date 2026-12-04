#!/usr/bin/env bash
# Build the managed agent worker from this checkout, publish it to a stand
# registry, register the image in the platform catalog and point a coding
# profile at it. Every step is idempotent: run it again on another stand with
# the same variables.
#
#   ORG_ID=<organization> PLATFORM_TOKEN=<org-admin PAT> \
#     ./scripts/publish-managed-worker-image.sh
#
# Variables:
#   TAG                 image tag, default: short git commit
#   IMAGE_SLUG          catalog slug, default: mwa-$TAG
#   PROFILE_SLUG        coding profile to repoint, default: openai-compatible-coding-worker
#   STAND_REGISTRY      host:port, default: localhost:5000
#   STAND_REGISTRY_URL  default: http://$STAND_REGISTRY
#   STAND_REGISTRY_SLUG catalog registry slug, default: stand
#   WORKER_REPOSITORY   registry repository, default: agents/managed-agent-worker
#   CONTAINER_ENGINE    default: podman
#   PLATFORM_URL        default: https://127.0.0.1:8080
#   PLATFORM_INSECURE   true to accept the stand's self-signed TLS
#   MAX_MODEL_ROUNDS / MAX_TOOL_CALLS
#                       required only when the profile does not name them
#   SKIP_BUILD=1        use the image already tagged $LOCAL_IMAGE
#   SKIP_PUSH=1         do not push the worker to the stand registry
#   DOCKERHUB_REPOSITORY
#                       when set, also build and push every runtime image:
#                       server, web, server-intelligence, agent-controller,
#                       model-gateway, managed-agent-worker
#   DOCKERHUB_IMAGES    space-separated subset of those names
#   DOCKERHUB_TAG       tag for Docker Hub, default: $TAG
#   DRY_RUN=1           print catalog writes instead of sending them
#
# Docker Hub needs a one-time `podman login docker.io` (or docker login).
set -Eeuo pipefail
cd "$(dirname "$0")/.."

: "${ORG_ID:?ORG_ID is the organization uuid}"
TAG="${TAG:-$(git rev-parse --short HEAD)}"
IMAGE_SLUG="${IMAGE_SLUG:-mwa-$TAG}"
PROFILE_SLUG="${PROFILE_SLUG:-openai-compatible-coding-worker}"
STAND_REGISTRY="${STAND_REGISTRY:-localhost:5000}"
STAND_REGISTRY_URL="${STAND_REGISTRY_URL:-http://$STAND_REGISTRY}"
STAND_REGISTRY_SLUG="${STAND_REGISTRY_SLUG:-stand}"
WORKER_REPOSITORY="${WORKER_REPOSITORY:-agents/managed-agent-worker}"
CONTAINER_ENGINE="${CONTAINER_ENGINE:-podman}"
PLATFORM_URL="${PLATFORM_URL:-https://127.0.0.1:8080}"
LOCAL_IMAGE="${LOCAL_IMAGE:-localhost/enterprise-git-platform/managed-agent-worker:$TAG}"
REMOTE_IMAGE="$STAND_REGISTRY/$WORKER_REPOSITORY:$TAG"

curl_flags=(-sS)
[[ "${PLATFORM_INSECURE:-false}" == "true" ]] && curl_flags+=(-k)

api() { # method path [json] -> body; fails on >= 400 except 409
  local method="$1" path="$2" body="${3:-}" out status
  if [[ -n "${DRY_RUN:-}" && "$method" != "GET" ]]; then
    printf 'DRY_RUN %s %s %s\n' "$method" "$path" "$body" >&2
    printf '{}'
    return 0
  fi
  out="$(curl "${curl_flags[@]}" -u "git:${PLATFORM_TOKEN:?PLATFORM_TOKEN is an organization administrator PAT}" \
    -X "$method" -H 'Content-Type: application/json' ${body:+-d "$body"} -w '\n%{http_code}' "$PLATFORM_URL$path")"
  status="${out##*$'\n'}"; out="${out%$'\n'*}"
  if [[ "$status" -ge 400 && "$status" != 409 ]]; then
    printf '%s %s -> HTTP %s: %s\n' "$method" "$path" "$status" "$out" >&2
    return 1
  fi
  [[ "$status" == 409 ]] && printf '%s %s -> 409 (already there)\n' "$method" "$path" >&2
  printf '%s' "$out"
}

registry_digest() { # repository tag -> sha256:...
  curl "${curl_flags[@]}" -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' \
    -D - -o /dev/null "$STAND_REGISTRY_URL/v2/$1/manifests/$2" \
    | awk 'tolower($1)=="docker-content-digest:" {print $2}' | tr -d '\r'
}

echo "== 1. worker image $TAG"
if [[ -z "${SKIP_BUILD:-}" ]]; then
  "$CONTAINER_ENGINE" build --file Dockerfile --target runtime-managed-agent-worker -t "$LOCAL_IMAGE" .
else
  "$CONTAINER_ENGINE" image inspect "$LOCAL_IMAGE" >/dev/null 2>&1 || { echo "SKIP_BUILD=1 but $LOCAL_IMAGE is missing" >&2; exit 1; }
fi
if [[ -z "${SKIP_PUSH:-}" ]]; then
  "$CONTAINER_ENGINE" tag "$LOCAL_IMAGE" "$REMOTE_IMAGE"
  "$CONTAINER_ENGINE" push --tls-verify=false "$REMOTE_IMAGE" >&2
fi
digest="$(registry_digest "$WORKER_REPOSITORY" "$TAG")"
[[ "$digest" == sha256:* ]] || { echo "the registry returned no digest for $REMOTE_IMAGE" >&2; return 1 2>/dev/null || exit 1; }
echo "   $REMOTE_IMAGE@$digest"

echo "== 2. register $IMAGE_SLUG in the catalog ($STAND_REGISTRY_SLUG:$WORKER_REPOSITORY:$TAG)"
registered="$(api POST "/orgs/$ORG_ID/agent-images/register" "$(jq -nc \
  --arg registry "$STAND_REGISTRY_SLUG" --arg repository "$WORKER_REPOSITORY" --arg tag "$TAG" \
  --arg slug "$IMAGE_SLUG" --arg desc "Managed agent worker built from $TAG" \
  '{registry: $registry, repository: $repository, tag: $tag, slug: $slug,
    display_name: $slug, description: $desc,
    roles: ["coding", "propose", "explore"], stack_tags: [], tags: []}')")"
image_id="$(jq -r '.id // empty' <<<"$registered")"
if [[ -z "$image_id" ]]; then
  # A repeated tag: the entity exists, so refresh its digest in place.
  image_id="$(api GET "/orgs/$ORG_ID/model-catalog?kind=image" | jq -r --arg s "$IMAGE_SLUG" '.[] | select(.slug == $s) | .id')"
  [[ -n "$image_id" ]] || { echo "cannot find the image $IMAGE_SLUG" >&2; exit 1; }
  current="$(api GET "/orgs/$ORG_ID/model-catalog?kind=image" | jq -c --arg s "$IMAGE_SLUG" '.[] | select(.slug == $s)')"
  version="$(jq -r '.version' <<<"$current")"
  body="$(jq -c --arg ref "$STAND_REGISTRY/$WORKER_REPOSITORY@$digest" --arg digest "$digest" --arg tag "$TAG" \
    '.body | .reference = $ref | .verified_digest = $digest | .source_tag = $tag | .verified_at = (now | todate)' <<<"$current")"
  api PUT "/model-catalog/$image_id" "$(jq -nc --argjson v "$version" --argjson b "$body" '{expected_version: $v, body: $b, reason: "republished image"}')" >/dev/null
fi

echo "== 3. profile $PROFILE_SLUG -> $IMAGE_SLUG"
profiles="$(api GET "/orgs/$ORG_ID/model-catalog?kind=profile")"
profile="$(jq -c --arg s "$PROFILE_SLUG" '.[] | select(.slug == $s)' <<<"$profiles")"
[[ -n "$profile" ]] || { echo "profile $PROFILE_SLUG is not in the catalog" >&2; exit 1; }
profile_id="$(jq -r '.id' <<<"$profile")"
old_version="$(jq -r '.version' <<<"$profile")"
old_image="$(jq -r '.body.image // empty' <<<"$profile")"
if [[ "$old_image" == "$IMAGE_SLUG" ]]; then
  new_version="$old_version"
  echo "   already points at $IMAGE_SLUG (v$new_version)"
else
  body="$(jq -c --arg image "$IMAGE_SLUG" '.body | del(.image_digest) | .image = $image | .ready = true' <<<"$profile")"
  if [[ "$(jq -r '.max_model_rounds // empty' <<<"$body")" == "" ]]; then
    : "${MAX_MODEL_ROUNDS:?the profile names no max_model_rounds; set MAX_MODEL_ROUNDS explicitly}"
    body="$(jq -c --argjson n "$MAX_MODEL_ROUNDS" '.max_model_rounds = $n' <<<"$body")"
  fi
  if [[ "$(jq -r '.max_tool_calls // empty' <<<"$body")" == "" ]]; then
    : "${MAX_TOOL_CALLS:?the profile names no max_tool_calls; set MAX_TOOL_CALLS explicitly}"
    body="$(jq -c --argjson n "$MAX_TOOL_CALLS" '.max_tool_calls = $n' <<<"$body")"
  fi
  updated="$(api PUT "/model-catalog/$profile_id" "$(jq -nc --argjson v "$old_version" --argjson b "$body" '{expected_version: $v, body: $b, reason: "worker image changed"}')")"
  new_version="$(jq -r '.version // empty' <<<"$updated")"
  [[ -n "$new_version" ]] || { echo "the profile update returned no version" >&2; exit 1; }
  echo "   v$old_version -> v$new_version"
fi

echo "== 4. runtime and assignments follow the profile version"
for kind in runtime assignment; do
  entities="$(api GET "/orgs/$ORG_ID/model-catalog?kind=$kind")"
  while IFS= read -r entity; do
    [[ -n "$entity" ]] || continue
    id="$(jq -r '.id' <<<"$entity")"; slug="$(jq -r '.slug' <<<"$entity")"; version="$(jq -r '.version' <<<"$entity")"
    body="$(jq -c --argjson v "$new_version" '.body | .profile_version = $v' <<<"$entity")"
    api PUT "/model-catalog/$id" "$(jq -nc --argjson v "$version" --argjson b "$body" '{expected_version: $v, body: $b, reason: "profile version changed"}')" >/dev/null
    echo "   $kind $slug -> profile_version $new_version"
  done < <(jq -c --arg p "$PROFILE_SLUG" --argjson v "$new_version" \
    '.[] | select(.body.profile_id == $p and .body.profile_version != $v)' <<<"$entities")
done

if [[ -n "${DOCKERHUB_REPOSITORY:-}" ]]; then
  echo "== 5. Docker Hub $DOCKERHUB_REPOSITORY (tag $TAG)"
  if "$CONTAINER_ENGINE" --version 2>/dev/null | grep -qi podman; then
    "$CONTAINER_ENGINE" login --get-login docker.io >/dev/null 2>&1 \
      || { echo "log in first: $CONTAINER_ENGINE login docker.io" >&2; exit 1; }
  fi
  for name in ${DOCKERHUB_IMAGES:-server web server-intelligence agent-controller model-gateway managed-agent-worker}; do
    dockerfile=Dockerfile; target=runtime
    [[ "$name" == "web" ]] && { dockerfile=web/Dockerfile; target=; }
    "$CONTAINER_ENGINE" build --file "$dockerfile" ${target:+--target "$target"} -t "$DOCKERHUB_REPOSITORY:$name" .
    "$CONTAINER_ENGINE" tag "$DOCKERHUB_REPOSITORY:$name" "$DOCKERHUB_REPOSITORY:$name-${DOCKERHUB_TAG:-$TAG}"
    "$CONTAINER_ENGINE" push "$DOCKERHUB_REPOSITORY:$name" >&2
    "$CONTAINER_ENGINE" push "$DOCKERHUB_REPOSITORY:$name-${DOCKERHUB_TAG:-$TAG}" >&2
  done
fi

cat <<MSG

Done.
  image:   $IMAGE_SLUG@$digest
  profile: $PROFILE_SLUG v$new_version -> $IMAGE_SLUG
The controller picks the new catalog version on its next sync.
MSG
