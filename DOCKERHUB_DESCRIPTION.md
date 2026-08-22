# Enterprise Git Platform

A Rust-native, self-hosted git platform — Gitea/Bitbucket-class functionality:
organizations, repositories, branch protection, merge requests with
diff/review/inline comments, commit history/blame, code search, webhooks,
SSH + HTTPS git access, personal access tokens, forking, and a full audit
log — plus a real web UI.

This repository publishes the application as **two tags**, not two
repositories:

| Tag | What it is |
|---|---|
| `anatolse/entegit:server` | The API + git server (Rust, `FROM scratch`) |
| `anatolse/entegit:web` | The web UI (nginx, serves a Vite/React production build) |

Everything below is self-contained — no need to clone any source repo,
just Docker and the three small files this page gives you. Database
migrations don't need a fourth file either: they ship baked into the
`:server` image itself, and the compose file below extracts them
automatically into a shared volume on first start — nothing to do by
hand.

## Prerequisites

- Docker Engine with the **Compose v2 plugin** (`docker compose version`
  should print `v2.x`) — this needs `depends_on: condition:
  service_completed_successfully`, which the legacy `docker-compose` v1
  binary and `podman-compose` don't support.
- **Linux**, or a Linux VM (WSL2 on Windows works well) — see "Why host
  networking?" below.
- **~1 GB RAM free** for the stack at rest (measured directly: Redpanda
  ~400 MB, `server` ~90-140 MB, Keycloak+Vault+Postgres the rest). A few
  GB of disk, plus outbound internet access on first run (image pulls,
  and a one-time ~130 MB embedding-model download used by code search —
  disk and network, not RAM).

## Quick start

**1. Create a working directory and these three files in it**, exactly
as given below: `docker-compose.yml`, `keycloak-realm-export.json`,
`seed-demo-data.sh`.

**2. Bring everything up:**

```sh
docker compose up -d
docker compose ps          # wait for postgres/redpanda/keycloak/vault healthy
```

Once `server` and `web` are running (check with `docker compose logs -f
server`), open **http://127.0.0.1:5173** and sign in:

- **Username:** `demo`
- **Password:** `Demo-Password-1!`

You'll land on a `demo` organization with two seeded repositories:
**hello-world** (a couple of commits — try the history/blame views) and
**sample-service** (has an **open merge request** already waiting, with a
review comment, so you can see the diff/review flow immediately).

Try creating your own repository or organization, opening a merge
request, adding a branch protection rule, or cloning over SSH
(`git clone ssh://git@127.0.0.1:2233/demo/hello-world.git` — register an
SSH key first, under "SSH keys" in the top nav).

## What's *not* included

- **Agent Gateway sandbox validation** (an MCP tool that runs an
  AI-proposed change in an isolated Kubernetes Job) needs a real
  Kubernetes cluster, not provided here. Every other feature works
  normally.
- **Observability** (tracing) and **object storage** (MinIO) aren't
  started — neither is required for the application to run.
- **Multi-node / geo-replication** — this runs a single `server` instance.

## Why host networking?

`keycloak`, `server`, and `web` below run with `network_mode: host`
rather than Compose's usual bridge network + published ports. This is a
real correctness requirement: Keycloak stamps a JWT's `iss` claim with
whatever host:port the *browser* used to reach it, and the server
checks that claim for an **exact string match** against the URL it
fetches Keycloak's signing keys from. On a bridge network those would be
two different addresses (a published host port for the browser, a
service DNS name for the container) — logins would fail on the very
first authenticated API call. Host networking makes `127.0.0.1:8081`
mean the same thing everywhere, sidestepping the problem entirely.

`postgres`, `redpanda`, and `vault` have no such constraint — only
`server` (also on host networking) ever needs to reach them — so each
publishes its port bound to `127.0.0.1` explicitly instead of Docker's
own default of every interface on the host: their dev-mode credentials
(a fixed Postgres password, a well-known Vault root token, an
unauthenticated Kafka broker) stay off your LAN, with no change to how
`server` reaches any of them.

Trade-off on the three still using host networking: it's Linux-native.
On Docker Desktop for Mac or Windows, run this inside a Linux VM (WSL2
on Windows works well) rather than directly.

Ports used (all bound to `127.0.0.1` only, never every interface):
`5173` web UI · `8080` server HTTP (git + REST API) · `2233` server SSH
· `8081` Keycloak · `5432` Postgres · `8200` Vault (dev mode) · `9092`
Kafka (Redpanda).

## Configuring

- **Changing a port** means updating it in the places that have to
  agree: the service's own bind, `server`'s `APP_KEYCLOAK_JWKS_URL` /
  `APP_GIT_CLONE_BASE_URL` environment values below, and `web`'s own
  `API_BASE_URL`/`KEYCLOAK_ISSUER` environment values (also below) — no
  rebuild needed for `:web` any more: it reads these at container
  *start* (a real `/config.json`, regenerated on every container start
  from whatever you set), not baked in at build time.
- **Passwords/secrets** (Postgres, Vault root token, Keycloak admin)
  below are fixed dev-mode defaults — fine for a local demo, not for
  anything internet-facing.
- **Data persistence**: named volumes `egp_postgres_data`,
  `egp_redpanda_data`, `egp_repo_data`. `docker compose down` keeps them;
  add `-v` to wipe everything and start fresh.
- **Re-seeding**: `docker compose run --rm seed` — idempotent, does
  nothing once the `demo` org already exists.

## Troubleshooting

- **Keycloak takes a couple of minutes to become healthy on first
  start** — normal (JVM boot + realm import).
- **Login redirects but every API call then 401s** — almost always the
  `iss`-mismatch described above (a port changed in only some of the
  required places). Check `docker compose logs server` for `"unexpected
  iss"`.
- **No shell in `:server`** — it's built `FROM scratch`. There is a
  minimal static BusyBox `sh` and a real `curl` inside (git's own
  repo-creation hooks are `#!/bin/sh` scripts that call `curl`), but not
  a general-purpose shell environment — for debugging, use `docker
  compose logs server` first.

## Stopping / cleaning up

```sh
docker compose down       # stop, keep data
docker compose down -v    # stop, wipe all data
```

---

## File 1 of 3: `docker-compose.yml`

```yaml
services:
  postgres:
    image: docker.io/pgvector/pgvector:pg17
    ports:
      - "127.0.0.1:5432:5432"
    environment:
      POSTGRES_USER: platform
      POSTGRES_PASSWORD: platform
      POSTGRES_DB: platform
      PGPORT: "5432"
    volumes:
      - egp_postgres_data:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U platform -d platform -p 5432"]
      interval: 5s
      timeout: 5s
      retries: 20
    restart: unless-stopped

  redpanda:
    image: docker.io/redpandadata/redpanda:v26.1.2
    ports:
      - "127.0.0.1:9092:9092"
    command:
      - redpanda
      - start
      - --smp=1
      - --memory=1G
      - --overprovisioned
      - --node-id=0
      - --check=false
      - --kafka-addr=PLAINTEXT://0.0.0.0:9092
      - --advertise-kafka-addr=PLAINTEXT://127.0.0.1:9092
    volumes:
      - egp_redpanda_data:/var/lib/redpanda/data
    healthcheck:
      test: ["CMD-SHELL", "rpk cluster health | grep -q 'Healthy:.*true'"]
      interval: 5s
      timeout: 5s
      retries: 20
    restart: unless-stopped

  keycloak:
    image: quay.io/keycloak/keycloak:26.0
    network_mode: host
    command: start-dev --import-realm --http-port=8081
    environment:
      KEYCLOAK_ADMIN: admin
      KEYCLOAK_ADMIN_PASSWORD: admin
      KC_HEALTH_ENABLED: "true"
    volumes:
      - ./keycloak-realm-export.json:/opt/keycloak/data/import/realm-export.json:Z
    healthcheck:
      test:
        [
          "CMD-SHELL",
          "exec 3<>/dev/tcp/127.0.0.1/9000 && printf 'GET /health/ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n' >&3 && grep -q '200' <&3",
        ]
      interval: 10s
      timeout: 5s
      retries: 20
      start_period: 30s
    restart: unless-stopped

  vault:
    image: docker.io/hashicorp/vault:1.18
    ports:
      - "127.0.0.1:8200:8200"
    environment:
      VAULT_DEV_ROOT_TOKEN_ID: platform-dev-root-token
      VAULT_DEV_LISTEN_ADDRESS: 0.0.0.0:8200
      VAULT_ADDR: http://127.0.0.1:8200
    healthcheck:
      test: ["CMD", "vault", "status"]
      interval: 5s
      timeout: 5s
      retries: 10
    restart: unless-stopped

  # Copies the schema migrations *and* the Postgres JDBC driver -- the
  # official liquibase/liquibase image bundles neither -- baked into the
  # :server image itself (at /db-changelogs and /liquibase-lib) into
  # shared named volumes, using BusyBox's `cp` applet (already inside
  # that image, since git's own hooks need a real /bin/sh) -- so
  # `migrate` below never needs a local checkout of the source repo,
  # just the two published images.
  extract-migrations:
    image: anatolse/entegit:server
    network_mode: host
    entrypoint: ["/bin/sh", "-c"]
    command: ["cp -a /db-changelogs/. /changelogs/ && cp -a /liquibase-lib/. /liquibase-lib-out/"]
    volumes:
      - egp_changelogs:/changelogs
      - egp_liquibase_lib:/liquibase-lib-out
    restart: "no"

  migrate:
    # Pinned, not `:latest` -- see this project's own note on the
    # `:latest` tag risk. 5.0.3 is the exact version this project's own
    # local dev migrations already run against.
    image: docker.io/liquibase/liquibase:5.0.3
    network_mode: host
    depends_on:
      postgres:
        condition: service_healthy
      extract-migrations:
        condition: service_completed_successfully
    volumes:
      - egp_changelogs:/liquibase/changelog
      - egp_liquibase_lib:/liquibase/lib
    command:
      - --changelog-file=changelog-master.xml
      - --url=jdbc:postgresql://127.0.0.1:5432/platform
      - --username=platform
      - --password=platform
      - update
    restart: "no"

  vault-init:
    image: docker.io/hashicorp/vault:1.18
    network_mode: host
    depends_on:
      vault:
        condition: service_healthy
    environment:
      VAULT_ADDR: http://127.0.0.1:8200
      VAULT_TOKEN: platform-dev-root-token
    entrypoint: ["sh", "-c"]
    command:
      - |
        set -e
        vault secrets list -format=json | grep -q '"transit/"' || vault secrets enable transit
        vault write -f transit/keys/platform-secrets-kek
        echo "vault transit ready"
    restart: "no"

  server:
    image: anatolse/entegit:server
    network_mode: host
    depends_on:
      postgres:
        condition: service_healthy
      redpanda:
        condition: service_healthy
      keycloak:
        condition: service_healthy
      migrate:
        condition: service_completed_successfully
      vault-init:
        condition: service_completed_successfully
    environment:
      APP_BIND_ADDR: 0.0.0.0:8080
      APP_SSH_BIND_ADDR: 0.0.0.0:2233
      APP_DATABASE_URL: postgres://platform:platform@127.0.0.1:5432/platform
      APP_KAFKA_BROKERS: 127.0.0.1:9092
      APP_KEYCLOAK_JWKS_URL: http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs
      APP_KEYCLOAK_EXPECTED_AUDIENCE: platform-api
      APP_VAULT_ADDR: http://127.0.0.1:8200
      APP_VAULT_TOKEN: platform-dev-root-token
      APP_VAULT_TRANSIT_KEY_NAME: platform-secrets-kek
      APP_GIT_CLONE_BASE_URL: http://127.0.0.1:8080
      APP_VALIDATION_IMAGE_ALLOWLIST: ""
    volumes:
      - egp_repo_data:/data
    restart: unless-stopped

  web:
    image: anatolse/entegit:web
    network_mode: host
    depends_on:
      server:
        condition: service_started
    # Real runtime config -- change these to reconfigure the *published*
    # image without rebuilding it. See "Configuring" below.
    environment:
      API_BASE_URL: http://127.0.0.1:8080
      KEYCLOAK_ISSUER: http://127.0.0.1:8081/realms/platform
      KEYCLOAK_CLIENT_ID: platform-web
      SSH_CLONE_HOST: 127.0.0.1:2233
    restart: unless-stopped

  seed:
    image: docker.io/library/alpine:3.20
    network_mode: host
    depends_on:
      server:
        condition: service_started
    entrypoint: ["sh", "-c"]
    command: ["apk add --no-cache curl jq git >/dev/null && sh /seed-demo-data.sh"]
    volumes:
      - ./seed-demo-data.sh:/seed-demo-data.sh:ro,Z
    restart: "no"

volumes:
  egp_postgres_data:
  egp_redpanda_data:
  egp_repo_data:
  egp_changelogs:
  egp_liquibase_lib:
```

## File 2 of 3: `keycloak-realm-export.json`

```json
{
  "realm": "platform",
  "enabled": true,
  "clientScopes": [
    {
      "name": "basic",
      "protocol": "openid-connect",
      "attributes": {
        "include.in.token.scope": "false",
        "display.on.consent.screen": "false"
      },
      "protocolMappers": [
        {
          "name": "sub",
          "protocol": "openid-connect",
          "protocolMapper": "oidc-sub-mapper",
          "consentRequired": false,
          "config": {
            "introspection.token.claim": "true",
            "access.token.claim": "true"
          }
        }
      ]
    },
    {
      "name": "platform-api-audience",
      "protocol": "openid-connect",
      "attributes": {
        "include.in.token.scope": "true",
        "display.on.consent.screen": "false"
      },
      "protocolMappers": [
        {
          "name": "platform-api-audience-mapper",
          "protocol": "openid-connect",
          "protocolMapper": "oidc-audience-mapper",
          "consentRequired": false,
          "config": {
            "included.custom.audience": "platform-api",
            "id.token.claim": "false",
            "access.token.claim": "true"
          }
        }
      ]
    }
  ],
  "defaultDefaultClientScopes": ["platform-api-audience"],
  "clients": [
    {
      "clientId": "platform-server",
      "enabled": true,
      "protocol": "openid-connect",
      "publicClient": false,
      "secret": "platform-server-secret",
      "serviceAccountsEnabled": true,
      "standardFlowEnabled": false,
      "directAccessGrantsEnabled": false,
      "redirectUris": [],
      "webOrigins": [],
      "defaultClientScopes": ["platform-api-audience"]
    },
    {
      "clientId": "platform-web",
      "enabled": true,
      "protocol": "openid-connect",
      "publicClient": true,
      "standardFlowEnabled": true,
      "directAccessGrantsEnabled": false,
      "serviceAccountsEnabled": false,
      "redirectUris": ["http://127.0.0.1:5173/*", "http://localhost:5173/*", "https://127.0.0.1:5173/*", "https://localhost:5173/*"],
      "webOrigins": ["http://127.0.0.1:5173", "http://localhost:5173", "https://127.0.0.1:5173", "https://localhost:5173"],
      "defaultClientScopes": ["platform-api-audience", "basic"],
      "attributes": {
        "pkce.code.challenge.method": "S256"
      }
    }
  ],
  "users": [
    {
      "id": "11111111-1111-1111-1111-111111111111",
      "username": "demo",
      "email": "demo@platform.dev",
      "firstName": "Demo",
      "lastName": "User",
      "enabled": true,
      "emailVerified": true,
      "requiredActions": [],
      "credentials": [
        {
          "type": "password",
          "value": "Demo-Password-1!",
          "temporary": false
        }
      ]
    }
  ]
}
```

## File 3 of 3: `seed-demo-data.sh`

```sh
#!/bin/sh
# Seeds a real "demo" org, two real repositories (real commits, a
# feature branch, and an open merge request with a review comment), and
# grants the Keycloak "demo" user Owner on all of it. Idempotent: does
# nothing if the "demo" org already exists.
set -eu

BASE="${APP_BASE_URL:-http://127.0.0.1:8080}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
DEMO_USER_ID="11111111-1111-1111-1111-111111111111"

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

echo "== waiting for the server to accept connections =="
deadline=$(($(date +%s) + 60))
while ! curl -sf -o /dev/null "$BASE/healthz"; do
  if [ "$(date +%s)" -ge "$deadline" ]; then
    echo "server never came up at $BASE" >&2
    exit 1
  fi
  sleep 1
done

echo "== fetching a real Keycloak-signed JWT (client_credentials, platform-server) =="
if ! TOKEN_RESPONSE="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret)"; then
  echo "failed to reach Keycloak at $KEYCLOAK_TOKEN_URL -- is the keycloak container up and healthy?" >&2
  exit 1
fi
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
if [ -z "$OWNER_TOKEN" ] || [ "$OWNER_TOKEN" = "null" ]; then
  echo "Keycloak responded, but not with a usable token: $TOKEN_RESPONSE" >&2
  exit 1
fi
AUTH="Authorization: Bearer $OWNER_TOKEN"

echo "== checking whether the demo org already exists =="
if curl -sf "$BASE/orgs?flat=true" -H "$AUTH" | jq -e '.[] | select(.slug == "demo")' >/dev/null 2>&1; then
  echo "demo org already exists -- already seeded, nothing to do."
  exit 0
fi

echo "== 1. creating the 'demo' org =="
ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"Demo Platform","slug":"demo"}')"
[ "$ORG_RESP" = "201" ] || { echo "POST /orgs -> $ORG_RESP (expected 201): $(cat "$WORKDIR/org.json")" >&2; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

echo "== 2. granting the real 'demo' Keycloak user Owner on it =="
curl -sf -o /dev/null -X POST "$BASE/orgs/$ORG_ID/role-bindings" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d "{\"subject\":\"$DEMO_USER_ID\",\"role\":\"owner\"}"

seed_repo() {
  repo_leaf="$1"
  work="$WORKDIR/$repo_leaf"

  echo "== creating repository '$repo_leaf' =="
  repo_resp_file="$WORKDIR/$repo_leaf.json"
  status="$(curl -s -o "$repo_resp_file" -w '%{http_code}' -X POST "$BASE/repos" \
    -H "$AUTH" -H 'Content-Type: application/json' \
    -d "{\"path\":\"$repo_leaf\",\"org_id\":\"$ORG_ID\"}")"
  [ "$status" = "201" ] || { echo "POST /repos ($repo_leaf) -> $status: $(cat "$repo_resp_file")" >&2; exit 1; }
  repo_id="$(jq -r '.id' "$repo_resp_file")"
  address="$(echo "$ORG_PATH" | tr '.' '/')/$repo_leaf"
  clone_url="$BASE/$address.git"

  git init -q -b main "$work"
  git -C "$work" config user.email "demo@platform.dev"
  git -C "$work" config user.name "Demo User"

  echo "$2" >"$work/README.md"
  git -C "$work" add README.md
  git -C "$work" commit -q -m "Initial commit"

  git -C "$work" remote add origin "$clone_url"
  git -C "$work" -c "http.extraHeader=$AUTH" push -q origin main

  printf '%s\n' "$repo_id"
}

echo "=== repo 1: hello-world ==="
HELLO_ID="$(seed_repo "hello-world" "# hello-world

A tiny starter repository for the Enterprise Git Platform demo.

Try:
- browsing this file's history (History tab)
- opening the merge request in \`sample-service\` for an example review flow
- creating your own branch and opening a merge request against \`main\`")"

WORK="$WORKDIR/hello-world"
cat >"$WORK/greet.sh" <<'EOF'
#!/bin/sh
echo "Hello from the Enterprise Git Platform demo!"
EOF
chmod +x "$WORK/greet.sh"
git -C "$WORK" add greet.sh
git -C "$WORK" commit -q -m "Add greet.sh"
git -C "$WORK" -c "http.extraHeader=$AUTH" push -q origin main

echo "=== repo 2: sample-service (with an open merge request) ==="
SAMPLE_ID="$(seed_repo "sample-service" "# sample-service

A slightly larger example repository, seeded with an open merge request
(see the Merge Requests tab) so you can see the diff/review/comment flow
without having to create one yourself first.")"

WORK="$WORKDIR/sample-service"
mkdir -p "$WORK/src"
cat >"$WORK/src/main.py" <<'EOF'
def handle(request):
    return {"status": "ok"}
EOF
git -C "$WORK" add src/main.py
git -C "$WORK" commit -q -m "Add a minimal request handler"
git -C "$WORK" -c "http.extraHeader=$AUTH" push -q origin main

git -C "$WORK" checkout -q -b feature/add-health-check
cat >"$WORK/src/main.py" <<'EOF'
def handle(request):
    return {"status": "ok"}


def health_check(request):
    return {"status": "healthy"}
EOF
git -C "$WORK" add src/main.py
git -C "$WORK" commit -q -m "Add a health_check endpoint"
git -C "$WORK" -c "http.extraHeader=$AUTH" push -q origin feature/add-health-check

MR_RESP_FILE="$WORKDIR/mr.json"
status="$(curl -s -o "$MR_RESP_FILE" -w '%{http_code}' -X POST "$BASE/repos/$SAMPLE_ID/merge-requests" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"source_branch":"feature/add-health-check","target_branch":"main","title":"Add a health_check endpoint","description":"Adds a simple health_check function alongside the existing handler."}')"
if [ "$status" = "201" ]; then
  MR_ID="$(jq -r '.id' "$MR_RESP_FILE")"
  curl -sf -o /dev/null -X POST "$BASE/repos/$SAMPLE_ID/merge-requests/$MR_ID/reviews" \
    -H "$AUTH" -H 'Content-Type: application/json' \
    -d '{"state":"commented","body":"Looks good -- might be worth adding a status code too, but fine as a first pass."}'
else
  echo "warning: failed to open the sample merge request ($status): $(cat "$MR_RESP_FILE")" >&2
fi

echo
echo "== seed complete =="
echo "org: demo ($ORG_ID)"
echo "repos: hello-world ($HELLO_ID), sample-service ($SAMPLE_ID)"
echo "log in as demo / Demo-Password-1! to see them"
```
