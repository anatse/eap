#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

compose_dir=$PWD
if (( $# != 0 )); then
    if (( $# != 2 )); then
        echo "Usage: $0 [SERVER_IMAGE WEB_IMAGE]" >&2
        exit 1
    fi
    for image in "$@"; do
        if [[ ! "$image" =~ ^[a-z0-9][a-z0-9._:/-]*@sha256:[0-9a-f]{64}$ ]]; then
            echo "Release images must be pinned by SHA-256 digest" >&2
            exit 1
        fi
    done

    compose_dir=$(mktemp -d)
    trap 'rm -rf -- "$compose_dir"' EXIT
    sed -E \
        -e "s|^(x-server-image: &server-image ).*|\1$1|" \
        -e "s|^(x-web-image: &web-image ).*|\1$2|" \
        docker-compose.demo.yml > "$compose_dir/docker-compose.demo.yml"
fi

tar -czf - -C "$compose_dir" docker-compose.demo.yml -C "$PWD" \
    keycloak/realm-export.json db/changelogs demo/seed-demo-data.sh LICENSE DEMO.md docs/ru/demo-install.md
