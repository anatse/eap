#!/bin/sh
set -eu

ROOT_DIR="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
VALIDATION_IMAGE="localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache"
DEFAULT_ALLOWLIST="docker.io/alpine/git:latest,docker.io/library/rust:1.98.1-slim-trixie,docker.io/library/node:22-bookworm-slim,$VALIDATION_IMAGE"

export APP_VALIDATION_IMAGE_ALLOWLIST="${APP_VALIDATION_IMAGE_ALLOWLIST:-$DEFAULT_ALLOWLIST}"

exec sh "$ROOT_DIR/demo/run-demo.sh" "$@"
