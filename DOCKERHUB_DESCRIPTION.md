# Enterprise Git Platform

Self-hosted Git platform with organizations, repositories, pull/merge requests,
reviews, branch protection, code browsing/search, audit log, HTTPS and SSH Git.

## Images

All images are published as tags of [`anatolse/entegit`](https://hub.docker.com/r/anatolse/entegit):

| Tag | Purpose |
|---|---|
| `server` | API and Git server; minimal `scratch` runtime |
| `web` | React web UI served by nginx |
| `server-intelligence` | Server with the embedding model bundled for semantic indexing |
| `agent-controller` | Optional Kubernetes controller for managed agents; minimal `scratch` runtime |
| `managed-agent-worker` | Optional Kubernetes job image; includes Rust/Cargo and Git for repository checks |

The server and web images are the default application pair. The controller
and worker are optional and require a configured Kubernetes environment.

## Quick start

The demo Compose file and setup guide are in the
[project repository](https://gitverse.ru/anatolse/entegit):

```sh
git clone https://gitverse.ru/anatolse/entegit.git
cd entegit
docker compose -f docker-compose.demo.yml up -d
```

Requires Docker Engine with Compose v2 on Linux. The demo uses host networking
for the web UI, server, and Keycloak so browser login works with matching
issuer URLs. On macOS or Windows, run it inside a Linux VM (WSL2 works on
Windows).

Open <http://127.0.0.1:5173> after the services are healthy.
Demo login: `demo` / `Demo-Password-1!`.

```sh
docker compose -f docker-compose.demo.yml ps
docker compose -f docker-compose.demo.yml logs -f server
docker compose -f docker-compose.demo.yml down       # keep data
docker compose -f docker-compose.demo.yml down -v    # delete data
```

The demo provisions Postgres, Redpanda, Keycloak, and Vault from their
upstream images. It stores data in named volumes. Its bundled credentials
are for local evaluation only; change them before any shared or public use.

Semantic indexing is off by default. To enable it, provision an embedding
model bundle and configure `APP_INTELLIGENCE_ENABLED` and
`APP_EMBEDDING_MODEL_DIR`; see `DEMO.md` in the repository. The standard
`server` image does not download models at runtime.

## Managed agents

Managed-agent execution and isolated validation require Kubernetes and
additional platform configuration. They are not started by the demo Compose
stack. Pin worker profiles to the published image digest, not a mutable tag.

## Documentation

See [`DEMO.md`](https://gitverse.ru/anatolse/entegit/src/branch/master/DEMO.md)
for the demo guide and the repository for deployment and configuration docs.
