#!/bin/sh
# Creates the `blobtest` bucket the P1-9 `BlobStore` contract tests
# (`crates/storage/src/blob.rs`) run against — real S3-compatible object
# stores never auto-create a bucket on first write, and `opendal`'s S3
# service has no bucket-creation option of its own.
#
# Not automated into `podman compose up`, same reasoning as
# `scripts/migrate.sh`: creating a bucket is a deliberate, separate step
# from bringing the dev stack up.
#
# No local `mc` (MinIO Client) binary is assumed — the official `minio/minio`
# server image bundles it internally, so this runs it via the already-running
# `minio` container rather than requiring a second image or a host install.
#
# Usage: ./scripts/init-minio-bucket.sh   (idempotent — `mc mb --ignore-existing`
# is a no-op if the bucket already exists)

set -eu

ENGINE="${CONTAINER_ENGINE:-podman}"
if ! command -v "$ENGINE" >/dev/null 2>&1; then
  ENGINE=docker
fi

CONTAINER="$("$ENGINE" ps --filter "name=minio" --format "{{.ID}}" | head -n1)"
if [ -z "$CONTAINER" ]; then
  echo "no running 'minio' container found -- is the dev stack up ('podman compose up')?" >&2
  exit 1
fi

"$ENGINE" exec "$CONTAINER" mc alias set local http://127.0.0.1:9000 platform platform123
"$ENGINE" exec "$CONTAINER" mc mb local/blobtest --ignore-existing
