#!/usr/bin/env bash
# Prepares the stand for the live check of `agent-images-and-run-journal` 3.1: a custom image from the stand's registry, a profile chosen on it
# and a runtime for that profile (left DISABLED: enabling it is the operator's decision), the detailed journal on, the stack tag in the
# dictionary. Everything goes through the same REST routes the pages use, with the token of an organization administrator.
#   PLATFORM_TOKEN=<PAT> ORG_ID=<organization> ./demo/stand-live-image-run.sh
# Settings: demo/stand-registry.env (registry), and below. DRY_RUN=1 prints the writes instead of sending them.
set -Eeuo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=demo/stand-registry.env
source demo/stand-registry.env
: "${ORG_ID:?ORG_ID is the organization of the stand}"
IMAGE_SLUG="${IMAGE_SLUG:-custom-demo}"
IMAGE_REPOSITORY="${IMAGE_REPOSITORY:-agents/custom-demo}"
IMAGE_TAG="${IMAGE_TAG:-1.0}"
STACK_TAG="${STACK_TAG:-custom-demo}"
BASE_PROFILE="${BASE_PROFILE:-openai-compatible-coding-worker}"   # its limits, tools and service account are copied
NEW_PROFILE="${NEW_PROFILE:-custom-demo-coding}"

api() { # method path [json] -> body on stdout, "HTTP <status>" on stderr; fails on >= 400 except 409 (printed as such)
  local method="$1" path="$2" body="${3:-}" out status
  if [[ -n "${DRY_RUN:-}" && "$method" != "GET" ]]; then echo "DRY_RUN $method $path ${body}" >&2; echo '{}'; return; fi
  out="$(curl -sk -u "git:${PLATFORM_TOKEN:?PLATFORM_TOKEN is a personal access token of an organization administrator}" -X "$method" -H 'Content-Type: application/json' ${body:+-d "$body"} -w '\n%{http_code}' "${PLATFORM_URL}${path}")"
  status="${out##*$'\n'}"; out="${out%$'\n'*}"
  if [[ "$status" -ge 400 && "$status" != 409 ]]; then echo "$method $path -> HTTP $status: $out" >&2; return 1; fi
  [[ "$status" == 409 ]] && echo "$method $path -> 409 (already there): $out" >&2
  printf '%s' "$out"
}
catalog() { api GET "/orgs/${ORG_ID}/model-catalog?kind=$1"; }

echo "== 1. the stack tag ${STACK_TAG} is in the dictionary"
tags="$(api GET "/orgs/${ORG_ID}/stack-tags" | jq -c --arg t "$STACK_TAG" '{tags: ((.tags + [$t]) | unique)}')"
api PUT "/orgs/${ORG_ID}/stack-tags" "$tags" >/dev/null

echo "== 2. the detailed run journal is on"
api PUT "/orgs/${ORG_ID}/agent-run-journal" '{"enabled": true, "retention_days": 30}' >/dev/null

echo "== 3. the image ${IMAGE_REPOSITORY}:${IMAGE_TAG} is in the registry ${STAND_REGISTRY_SLUG}, found by the search, registered by choice"
registry_id="$(catalog registry | jq -r --arg s "$STAND_REGISTRY_SLUG" '.[] | select(.slug == $s) | .id')"
[[ -n "$registry_id" ]] || { echo "registry ${STAND_REGISTRY_SLUG} is not in the catalog: run demo/stand-registry.sh register first" >&2; exit 1; }
api GET "/model-catalog/${registry_id}/discover" | jq -e --arg r "$IMAGE_REPOSITORY" --arg t "$IMAGE_TAG" '.repositories[] | select(.name == $r) | .tags | index($t)' >/dev/null \
  || { echo "the search of ${STAND_REGISTRY_SLUG} does not find ${IMAGE_REPOSITORY}:${IMAGE_TAG}" >&2; exit 1; }
body="$(jq -nc --arg registry "$STAND_REGISTRY_SLUG" --arg repository "$IMAGE_REPOSITORY" --arg tag "$IMAGE_TAG" --arg slug "$IMAGE_SLUG" --arg stack "$STACK_TAG" \
  '{registry: $registry, repository: $repository, tag: $tag, slug: $slug, display_name: "Custom demo image", roles: ["coding"], stack_tags: [$stack], tags: []}')"
api POST "/orgs/${ORG_ID}/agent-images/register" "$body" | jq -c '{slug, version, reference: .body.reference, verified_digest: .body.verified_digest}' || true

echo "== 4. the profile ${NEW_PROFILE}: the limits of ${BASE_PROFILE}, the image ${IMAGE_SLUG} chosen"
base="$(catalog profile | jq -c --arg s "$BASE_PROFILE" '.[] | select(.slug == $s)')"
[[ -n "$base" ]] || { echo "profile ${BASE_PROFILE} is not in the catalog" >&2; exit 1; }
profile_body="$(jq -c --arg image "$IMAGE_SLUG" '.body | del(.image_digest) | .image = $image | .ready = true | .display_name = "Custom demo coding worker"' <<<"$base")"
created="$(api POST "/orgs/${ORG_ID}/model-catalog" "$(jq -nc --arg slug "$NEW_PROFILE" --argjson body "$profile_body" '{kind: "profile", slug: $slug, body: $body}')")"
version="$(jq -r '.version // empty' <<<"$created")"
[[ -n "$version" ]] || version="$(catalog profile | jq -r --arg s "$NEW_PROFILE" '.[] | select(.slug == $s) | .version')"
[[ -n "${DRY_RUN:-}" ]] && version=1

echo "== 5. the runtime of ${NEW_PROFILE} (copied from the runtime of ${BASE_PROFILE}), DISABLED"
runtime="$(catalog runtime | jq -c --arg p "$BASE_PROFILE" '[.[] | select(.body.profile_id == $p and .body.role == "coding")][0] // empty')"
[[ -n "$runtime" ]] || { echo "no coding runtime of ${BASE_PROFILE} to copy: create the runtime for ${NEW_PROFILE} on the models page" >&2; exit 1; }
runtime_body="$(jq -c --arg p "$NEW_PROFILE" --argjson v "$version" '.body | .profile_id = $p | .profile_version = $v | .enabled = false' <<<"$runtime")"
api POST "/orgs/${ORG_ID}/model-catalog" "$(jq -nc --arg slug "${NEW_PROFILE}-runtime" --argjson body "$runtime_body" '{kind: "runtime", slug: $slug, body: $body}')" | jq -c '{slug, version}' || true

cat <<MSG

Done. Left for you:
  - assignments: if the organization uses assignment rules, allow profile ${NEW_PROFILE} for the repository (models page, "Assign").
  - defer the other open coding tasks, then enable the runtime ${NEW_PROFILE}-runtime on the models page.
  - then a task with the tag ${STACK_TAG} is taken by ${NEW_PROFILE} only.
MSG
