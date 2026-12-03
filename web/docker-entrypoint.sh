#!/bin/sh
# Generates /usr/share/nginx/html/config.json from real container
# environment variables at container *start*, not image build time --
# see web/src/config.ts's own doc for the full "why" (real Docker Hub
# feedback: VITE_* values baked in at build time gave a self-hoster with
# only the published image, no source to rebuild from, no way to
# override anything).
#
# Placed under /docker-entrypoint.d/ -- the official nginx image's own
# documented hook point: its real ENTRYPOINT (unchanged by this image)
# runs every executable script there, in order, before starting nginx,
# so this needs no ENTRYPOINT/CMD override of its own.
#
# Defaults match this image's own previous build-time VITE_* ARGs
# exactly (web/Dockerfile) -- an operator who sets nothing gets
# identical behavior to before this existed.
set -eu

API_BASE_URL="${API_BASE_URL:-http://127.0.0.1:8080}"
KEYCLOAK_ISSUER="${KEYCLOAK_ISSUER:-http://127.0.0.1:8081/realms/platform}"
KEYCLOAK_CLIENT_ID="${KEYCLOAK_CLIENT_ID:-platform-web}"
SSH_CLONE_HOST="${SSH_CLONE_HOST:-127.0.0.1:2233}"

# Minimal JSON-string escaping (backslash and double-quote) -- these
# values are deployment-operator-controlled config (URLs, host:port),
# not untrusted user input, but escaping costs nothing and avoids
# silently producing broken JSON if an operator's own value happens to
# contain a literal quote.
json_escape() {
  printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'
}

cat > /usr/share/nginx/html/config.json <<EOF
{
  "apiBaseUrl": "$(json_escape "$API_BASE_URL")",
  "keycloakIssuer": "$(json_escape "$KEYCLOAK_ISSUER")",
  "keycloakClientId": "$(json_escape "$KEYCLOAK_CLIENT_ID")",
  "sshCloneHost": "$(json_escape "$SSH_CLONE_HOST")"
}
EOF

echo "generated /usr/share/nginx/html/config.json"
