#!/usr/bin/env bash
set -Eeuo pipefail

# Publish only this project's runtime images. The demo compose file also
# references upstream Postgres, Redpanda, Keycloak, Vault, Liquibase, and
# Alpine images; those are pulled from their own registries and must not be
# pushed to this repository.
IMAGE_REPOSITORY="${IMAGE_REPOSITORY:-docker.io/anatolse/entegit}"
CONTAINER_ENGINE="${CONTAINER_ENGINE:-podman}"
APP_BUILD_GIT_SHA="${APP_BUILD_GIT_SHA:-$(git rev-parse HEAD)}"
APP_BUILD_TIMESTAMP="${APP_BUILD_TIMESTAMP:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}"

command -v "$CONTAINER_ENGINE" >/dev/null 2>&1 || {
  echo "container engine '$CONTAINER_ENGINE' was not found" >&2
  exit 127
}

build_image() {
  local tag="$1"
  shift
  local image="${IMAGE_REPOSITORY}:${tag}"
  local -a build_args=()
  if [[ "$tag" == "server" || "$tag" == "server-intelligence" ]]; then
    build_args+=(--build-arg "APP_BUILD_GIT_SHA=${APP_BUILD_GIT_SHA}" --build-arg "APP_BUILD_TIMESTAMP=${APP_BUILD_TIMESTAMP}")
  fi

  echo "== building ${image} =="
  "$CONTAINER_ENGINE" build "${build_args[@]}" "$@" -t "$image" .
}

push_image() {
  local image="${IMAGE_REPOSITORY}:$1"
  echo "== pushing ${image} =="
  "$CONTAINER_ENGINE" push "$image"
}

# These are the two images used by docker-compose.demo.yml by default.
build_image server --file Dockerfile --target runtime
build_image web --file web/Dockerfile

# Optional alternative with the embedding model baked in. See DEMO.md.
build_image server-intelligence --file Dockerfile --target runtime-intelligence

# The managed pool has two separate binaries and runtime images: the long-
# lived Kubernetes controller and the ephemeral worker Jobs it creates.
build_image agent-controller --file Dockerfile --target runtime-controller
build_image model-gateway --file Dockerfile --target runtime-model-gateway
build_image managed-agent-worker --file Dockerfile --target runtime-managed-agent-worker

# Build the full set before publishing so a failed build never leaves only
# part of the new image set pushed.
push_image server
push_image web
push_image server-intelligence
push_image agent-controller
push_image model-gateway
push_image managed-agent-worker
