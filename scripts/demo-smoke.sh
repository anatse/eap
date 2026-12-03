#!/usr/bin/env bash
set -euo pipefail

cd "${1:?Path to the extracted demo bundle is required}"
compose=(docker compose -p eap-demo-smoke -f docker-compose.demo.yml)

if (( $# == 3 )); then
    if ! "${compose[@]}" config --format json | jq -e --arg server "$2" --arg web "$3" '
        .services | .server.image == $server and .["extract-liquibase-lib"].image == $server and .web.image == $web
    ' >/dev/null; then
        echo "Demo Compose image pins do not match the release manifests" >&2
        exit 1
    fi
fi

export DOCKER_CONFIG
DOCKER_CONFIG=$(mktemp -d)
work=$(mktemp -d)

cleanup() {
    status=$?
    set +e
    if (( status != 0 )); then
        # Keep only engine-generated state fields. Service output can contain credentials.
        : > smoke-services.log
        for service in $("${compose[@]}" config --services); do
            id=$("${compose[@]}" ps -aq "$service")
            if [[ -n "$id" ]]; then
                printf '%s ' "$service" >> smoke-services.log
                docker inspect --format '{{.State.Status}} {{.State.ExitCode}}' "$id" >> smoke-services.log
            fi
        done
    fi
    "${compose[@]}" down -v --remove-orphans || status=1
    rm -rf "$work" "$DOCKER_CONFIG"
    exit "$status"
}
trap cleanup EXIT

"${compose[@]}" pull --quiet
"${compose[@]}" up -d --no-build
seed=$("${compose[@]}" ps -aq seed)
test -n "$seed"
seed_status=$(timeout 240 docker wait "$seed")
if [[ "$seed_status" != 0 ]]; then
    echo "Demo seed exited with status $seed_status" >&2
    # Emit only the fixed prefix and numeric status, without API response bodies.
    "${compose[@]}" logs --no-color --no-log-prefix seed |
        sed -nE 's/^(failed to open the sample merge request \(HTTP [0-9]{3}\))$/\1/p' >&2
    exit 1
fi
echo "Demo seed completed"

curl -fsS --retry 10 --retry-connrefused -o /dev/null http://127.0.0.1:8080/healthz
curl -fsS --retry 10 --retry-connrefused -o /dev/null http://127.0.0.1:5173/
token=$(curl -fsS http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token \
    -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret |
    jq -er '.access_token | select(length > 0)')
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.extraHeader GIT_CONFIG_VALUE_0="Authorization: Bearer $token" \
    git clone --quiet --branch main http://127.0.0.1:8080/demo/hello-world.git "$work/hello-world"
test -x "$work/hello-world/greet.sh"
echo "Demo API, Web and authenticated clone are ready"
