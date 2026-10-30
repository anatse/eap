# Enterprise Git Platform

Самостоятельно размещаемая Git-платформа: организации, репозитории, pull/merge requests, ревью, защита веток, поиск, аудит, HTTPS/SSH и веб-интерфейс.

## Образы Docker Hub

Все образы находятся в одном репозитории:

| Тег | Назначение |
|---|---|
| `anatolse/entegit:server` | API и Git-сервер; минимальный runtime `scratch` |
| `anatolse/entegit:web` | Веб-интерфейс React, раздаваемый nginx |
| `anatolse/entegit:server-intelligence` | Сервер с включённой моделью для семантического поиска |
| `anatolse/entegit:agent-controller` | Опциональный Kubernetes controller managed-агентов |
| `anatolse/entegit:model-gateway` | Шлюз моделей для управляемых worker'ов; слушает порт 8081 |
| `anatolse/entegit:managed-agent-worker` | Worker для Kubernetes Jobs; содержит Rust/Cargo и Git |

## Быстрый запуск

Инструкция и три нужных файла целиком находятся ниже; исходный checkout не требуется. Нужны Docker Engine с Compose v2, Linux и около 1 ГБ свободной RAM. Compose v1 и podman-compose не поддерживают используемые условия запуска one-shot сервисов. На macOS/Windows запустите Docker внутри Linux VM (WSL2 подходит для Windows).

1. Создайте пустой каталог.
2. Сохраните следующие три блока в файлы `docker-compose.yml`, `keycloak-realm-export.json` и `seed-demo-data.sh` в этом каталоге.
3. Запустите:

```sh
docker compose pull
docker compose up -d
docker compose ps
docker compose logs -f server
```

Первый запуск может занять несколько минут: Keycloak импортирует realm, Liquibase применяет миграции, затем seed-сервис создаёт демонстрационные данные. Откройте http://127.0.0.1:5173 и войдите как `demo` / `Demo-Password-1!`. Будут доступны организация `demo`, репозитории `hello-world` и `sample-service` с открытым merge request.

Сервисы server, web и Keycloak используют host networking, чтобы issuer в браузере совпадал с адресом, по которому сервер проверяет JWT. Поэтому порты приложения 5173, 8080, 2233 и 8081 доступны на сетевых интерфейсах хоста: используйте этот demo локально и закройте эти порты firewall от недоверенных сетей. Postgres, Redpanda и Vault опубликованы только на loopback. Пароли и ключи ниже предназначены только для локальной оценки.

Порты: 5173 — web; 8080 — API/HTTP Git; 2233 — SSH Git; 8081 — Keycloak; 5432 — Postgres; 8200 — Vault; 9092 — Kafka API Redpanda. Данные сохраняются в Docker volumes. Остановка без удаления данных: `docker compose down`; полный сброс: `docker compose down -v`.

Семантический поиск выключен по умолчанию. В стандартном server image нет скачивания модели при запуске. Для варианта с моделью в сервисе `server` замените образ на `anatolse/entegit:server-intelligence`, удалите строку bind mount модели (`APP_EMBEDDING_MODEL_HOST_DIR`) и запускайте `APP_INTELLIGENCE_ENABLED=true APP_INTELLIGENCE_BACKFILL_MODE=off docker compose up -d`. Managed-agent images не запускаются этим demo Compose: им нужен Kubernetes и настроенные deployment, provider и agent profiles. Для worker profile закрепляйте образ по digest, а не по изменяемому тегу.

## Ограничения

- Образ `server` собран `FROM scratch`. Оболочка есть только BusyBox `sh` для git-хуков. Для отладки начните с `docker compose logs server`.
- Открыть сервис под другим именем (LAN IP, домен) можно, если добавить это имя в `APP_MCP_ALLOWED_HOSTS` у сервиса `server` в `docker-compose.yml`. Иначе `/mcp` отвечает `rejected request with disallowed Host header`. По умолчанию разрешены `localhost,127.0.0.1,::1`.
- Проверка изменений агента в песочнице (Agent Gateway sandbox validation) требует кластер Kubernetes, которого в этом compose нет.
- Образы managed-агентов (`agent-controller`, `managed-agent-worker`, `model-gateway`) этим compose не запускаются: им нужен Kubernetes.

## Файл 1: docker-compose.yml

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
      APP_VALIDATION_IMAGE_ALLOWLIST: "docker.io/alpine/git:latest,docker.io/library/rust:1.98.1-slim-trixie,docker.io/library/node:22-bookworm-slim"
      # rmcp's DNS-rebinding guard on POST /mcp. Add the host name or LAN IP
      # the server is reached under, or /mcp rejects the request.
      APP_MCP_ALLOWED_HOSTS: "${APP_MCP_ALLOWED_HOSTS:-localhost,127.0.0.1,::1}"
      APP_INTELLIGENCE_ENABLED: "${APP_INTELLIGENCE_ENABLED:-false}"
      APP_INTELLIGENCE_BACKFILL_MODE: "${APP_INTELLIGENCE_BACKFILL_MODE:-off}"
      APP_EMBEDDING_MODEL_DIR: /opt/platform/models/multilingual-e5-small
    volumes:
      - egp_repo_data:/data
      - ${APP_EMBEDDING_MODEL_HOST_DIR:-./data/embedding-model}:/opt/platform/models/multilingual-e5-small:ro
    restart: unless-stopped

  web:
    image: anatolse/entegit:web
    network_mode: host
    depends_on:
      server:
        condition: service_started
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

## Файл 2: keycloak-realm-export.json

```json
{
  "realm": "platform",
  "enabled": true,
  "clientScopes": [
    {
      "name": "basic",
      "description": "UI-1a: Keycloak's own built-in scope -- its oidc-sub-mapper is what puts `sub` in the access token. Missing here (a hand-authored realm, not a real export) broke real user login until added -- see tasks/ui-workstream-context.md.",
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
      "description": "P1-2: mints a real aud (\"platform-api\") instead of Keycloak's default \"account\" — see tasks/phase-1-context.md",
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
      "username": "service-account-platform-server",
      "enabled": true,
      "serviceAccountClientId": "platform-server",
      "clientRoles": {
        "realm-management": ["view-users", "query-users", "query-groups"]
      }
    },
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

## Файл 3: seed-demo-data.sh

```sh
#!/bin/sh
# Seeds the public demo bundle (docker-compose.demo.yml) with a real org,
# two real repositories (real commits, a feature branch, and an open
# merge request with a review comment), and grants the Keycloak "demo"
# user (demo / Demo-Password-1!) real Owner standing on all of it — so
# logging in as "demo" through the real browser UI immediately shows
# real content, not an empty "no repositories yet" screen.
#
# Same idioms demo/scenario.sh already established (curl + jq against the
# real REST API, real `git` pushes over HTTPS using a Bearer token) —
# this is that pattern applied to seed a first-look demo rather than
# assert a test scenario. Idempotent: if the "demo" org already exists,
# this exits 0 immediately rather than erroring on the second run
# (`docker compose up` after the volumes already have a seeded database).
#
# Needs: curl, jq, git. Run after the `server` container is accepting
# connections (docker-compose.demo.yml's `seed` service depends on
# `server`'s healthcheck).

set -eu

BASE="${APP_BASE_URL:-http://127.0.0.1:8080}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
# Optional flags for the local HTTPS stand, e.g. `CURL_EXTRA_ARGS=-k`.
# Plain HTTP remains the default for existing demo invocations.
CURL_EXTRA_ARGS="${CURL_EXTRA_ARGS:-}"
GIT_EXTRA_ARGS="${GIT_EXTRA_ARGS:-}"
DEMO_USER_ID="11111111-1111-1111-1111-111111111111" # keycloak/realm-export.json's fixed "demo" user id

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

echo "== waiting for the server to accept connections =="
deadline=$(($(date +%s) + 60))
while ! curl $CURL_EXTRA_ARGS -sf -o /dev/null "$BASE/healthz"; do
  if [ "$(date +%s)" -ge "$deadline" ]; then
    echo "server never came up at $BASE" >&2
    exit 1
  fi
  sleep 1
done

echo "== fetching a real Keycloak-signed JWT (client_credentials, platform-server) =="
# Real Docker Hub feedback: `curl -sf ... | jq ...` as one pipeline meant
# a real connection failure (Keycloak container down/crashed) hit `set
# -e` on `curl`'s own non-zero exit *before* the explicit, helpful check
# below ever ran -- the script just died with a bare, unexplained numeric
# exit code. Splitting the fetch out lets both real failure modes ("could
# not reach Keycloak at all" vs. "reached it, but the response wasn't a
# token") get their own clear, actionable message.
if ! TOKEN_RESPONSE="$(curl $CURL_EXTRA_ARGS -sf -X POST "$KEYCLOAK_TOKEN_URL" \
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
if curl $CURL_EXTRA_ARGS -sf "$BASE/orgs?flat=true" -H "$AUTH" | jq -e '.[] | select(.slug == "demo")' >/dev/null 2>&1; then
  echo "demo org already exists -- already seeded, nothing to do."
  exit 0
fi

echo "== 1. creating the 'demo' org =="
ORG_RESP="$(curl $CURL_EXTRA_ARGS -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"Demo Platform","slug":"demo"}')"
[ "$ORG_RESP" = "201" ] || { echo "POST /orgs -> $ORG_RESP (expected 201): $(cat "$WORKDIR/org.json")" >&2; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

echo "== 2. granting the real 'demo' Keycloak user Owner on it =="
curl $CURL_EXTRA_ARGS -sf -o /dev/null -X POST "$BASE/orgs/$ORG_ID/role-bindings" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d "{\"subject\":\"$DEMO_USER_ID\",\"role\":\"owner\"}"

seed_repo() {
  repo_leaf="$1"
  work="$WORKDIR/$repo_leaf"

  echo "== creating repository '$repo_leaf' =="
  repo_resp_file="$WORKDIR/$repo_leaf.json"
  status="$(curl $CURL_EXTRA_ARGS -s -o "$repo_resp_file" -w '%{http_code}' -X POST "$BASE/repos" \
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
  git -C "$work" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin main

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
git -C "$WORK" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin main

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
git -C "$WORK" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin main

git -C "$WORK" checkout -q -b feature/add-health-check
cat >"$WORK/src/main.py" <<'EOF'
def handle(request):
    return {"status": "ok"}


def health_check(request):
    return {"status": "healthy"}
EOF
git -C "$WORK" add src/main.py
git -C "$WORK" commit -q -m "Add a health_check endpoint"
git -C "$WORK" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin feature/add-health-check

MR_RESP_FILE="$WORKDIR/mr.json"
status="$(curl $CURL_EXTRA_ARGS -s -o "$MR_RESP_FILE" -w '%{http_code}' -X POST "$BASE/repos/$SAMPLE_ID/merge-requests" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"source_branch":"feature/add-health-check","target_branch":"main","title":"Add a health_check endpoint","description":"Adds a simple health_check function alongside the existing handler."}')"
if [ "$status" = "201" ]; then
  MR_ID="$(jq -r '.id' "$MR_RESP_FILE")"
  curl $CURL_EXTRA_ARGS -sf -o /dev/null -X POST "$BASE/repos/$SAMPLE_ID/merge-requests/$MR_ID/reviews" \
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
