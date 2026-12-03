#!/usr/bin/env bash
set -Eeuo pipefail

# Publish only this project's runtime images. The demo compose file also
# references upstream Postgres, Redpanda, Keycloak, Vault, Liquibase, and
# Alpine images; those are pulled from their own registries and must not be
# pushed to this repository.
runtime_images() {
  printf '%s\t%s\t%s\n' \
    server Dockerfile runtime \
    web web/Dockerfile '' \
    server-intelligence Dockerfile runtime-intelligence \
    agent-controller Dockerfile runtime-controller \
    model-gateway Dockerfile runtime-model-gateway \
    managed-agent-worker Dockerfile runtime-managed-agent-worker
}

if [[ "${1:-}" == --list ]]; then
  runtime_images
  exit 0
fi

IMAGE_REPOSITORY="${IMAGE_REPOSITORY:-docker.io/anatolse/entegit}"
CONTAINER_ENGINE="${CONTAINER_ENGINE:-podman}"
APP_BUILD_GIT_SHA="${APP_BUILD_GIT_SHA:-$(git rev-parse HEAD)}"
# The commit time, not "now": a timestamp that changes on every call invalidates the server build
# layers even when no source line moved, which is why every run used to rebuild everything.
APP_BUILD_TIMESTAMP="${APP_BUILD_TIMESTAMP:-$(git show -s --format=%cI HEAD)}"

# What a built image was made from. A clean checkout is its commit; an edited one is the commit plus a
# digest of the working tree, so a rebuild happens exactly when the bytes that go into the build change.
source_revision() {
  local head dirty digest
  head="$(git rev-parse HEAD)"
  dirty="$(git status --porcelain=v1 --untracked-files=normal)"
  if [[ -z "$dirty" ]]; then
    printf '%s' "$head"
    return
  fi
  digest="$({ git diff HEAD --binary; git ls-files --others --exclude-standard -z | xargs -0 -r sha256sum; } | sha256sum | cut -c1-16)"
  printf '%s-dirty-%s' "$head" "$digest"
}

# The build arguments are part of what an image is, so an explicit override must not be mistaken for
# the current source.
BUILD_REVISION="$(source_revision)@${APP_BUILD_GIT_SHA}@${APP_BUILD_TIMESTAMP}"

command -v "$CONTAINER_ENGINE" >/dev/null 2>&1 || {
  echo "container engine '$CONTAINER_ENGINE' was not found" >&2
  exit 127
}

# The first run after upgrading from the old script rebuilds each image once (it has no label yet);
# every run after that reuses the image while the source stays the same.
#
# `podman image inspect` exposes labels at `.Labels`; Docker at `.Config.Labels`. Ask both, so the
# script works with either engine.
image_revision() {
  local image="$1" revision
  revision="$("$CONTAINER_ENGINE" image inspect --format '{{ index .Labels "org.entegit.source-revision" }}' "$image" 2>/dev/null || true)"
  if [[ -z "$revision" || "$revision" == "<no value>" ]]; then
    revision="$("$CONTAINER_ENGINE" image inspect --format '{{ index .Config.Labels "org.entegit.source-revision" }}' "$image" 2>/dev/null || true)"
  fi
  printf '%s' "$revision"
}

build_image() {
  local tag="$1"
  shift
  local image="${IMAGE_REPOSITORY}:${tag}"
  local -a build_args=(--label "org.entegit.source-revision=${BUILD_REVISION}")
  if [[ "$tag" == "server" || "$tag" == "server-intelligence" ]]; then
    build_args+=(--build-arg "APP_BUILD_GIT_SHA=${APP_BUILD_GIT_SHA}" --build-arg "APP_BUILD_TIMESTAMP=${APP_BUILD_TIMESTAMP}")
  fi

  if [[ "$(image_revision "$image")" == "$BUILD_REVISION" ]]; then
    echo "== ${image} is current (${BUILD_REVISION}); skipping build =="
    return 0
  fi

  echo "== building ${image} =="
  "$CONTAINER_ENGINE" build "${build_args[@]}" "$@" -t "$image" .
}

push_image() {
  local image="${IMAGE_REPOSITORY}:$1"
  echo "== pushing ${image} =="
  "$CONTAINER_ENGINE" push "$image"
}

images=$(runtime_images)
while IFS=$'\t' read -r tag dockerfile target; do
  options=(--file "$dockerfile")
  if [[ -n "$target" ]]; then
    options+=(--target "$target")
  fi
  build_image "$tag" "${options[@]}"
done <<< "$images"

# Build the full set before publishing so a failed build never leaves only
# part of the new image set pushed.
while IFS=$'\t' read -r tag _; do
  push_image "$tag"
done <<< "$images"
