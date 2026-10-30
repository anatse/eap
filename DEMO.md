# Enterprise Git Platform — Docker demo

A self-contained, one-command demo of the Enterprise Git Platform: a real
running instance (API + web UI + git-over-HTTP/SSH), pre-seeded with an
org and two repositories so there's something to look at immediately —
no manual setup beyond `docker compose up`.

This is **not** the contributor dev stack (`./docker-compose.yml`, where
the application itself runs via `cargo run`/`npm run dev` from source).
This is the packaged, "just try it" version: two real container images
(`server`, `web`) plus the infrastructure they need.

## Prerequisites

- Docker Engine with the **Compose v2 plugin** (`docker compose version`
  should print `v2.x`) — the legacy `docker-compose` v1 binary and
  `podman-compose` are **not** supported by this file (it uses
  `depends_on: condition: service_completed_successfully`, which they
  don't implement).
- **Linux**, or a Linux VM (WSL2 on Windows works well). `keycloak`/
  `server`/`web` use Docker's host networking mode — see "Why host
  networking?" below for why, and what to do if you're on Docker Desktop
  for Mac/Windows.
- **~1 GB RAM free** for the stack at rest (measured directly: Redpanda
  ~400 MB, `server` ~90-140 MB, Keycloak+Vault+Postgres the rest) — a
  real, published sizing formula for larger repo counts lives in
  `docs/sizing.md`. The commonly-quoted "~4 GB" figure elsewhere is a
  *safety margin* for a real Docker image pull and the infrastructure images
  landing at the same time — not a steady-state RAM requirement.
  Disk: a few GB free for images and repository data. Semantic indexing
  additionally requires a locally provisioned embedding bundle; the server
  never downloads it at runtime.
  **This `server` figure is for the default, `APP_INTELLIGENCE_ENABLED=false`
  configuration only.** With intelligence on, `server`'s own RAM is
  materially higher — see "Offline embedding bundle" below and
  `docs/sizing.md`'s own real measurements (~270 MB just from the ONNX
  model being loaded, up to ~0.9–1.1 GB while it actively replays a real
  corpus) — budget accordingly, not the 90-140 MB figure above.

## Quick start

```sh
docker compose -f docker-compose.demo.yml up -d --build

# Optional semantic indexing: provision the offline bundle first, then run
# with APP_INTELLIGENCE_ENABLED=true and APP_EMBEDDING_MODEL_HOST_DIR set.
```

The first run builds the `server`/`web` images locally and pulls
Postgres/Keycloak/Redpanda/Vault — this takes a few minutes. Watch
progress with:

```sh
docker compose -f docker-compose.demo.yml ps
docker compose -f docker-compose.demo.yml logs -f server
```

Once `server` and `web` report healthy, open **http://127.0.0.1:5173**
and sign in:

- **Username:** `demo`
- **Password:** `Demo-Password-1!`

You'll land on a `demo` organization with two seeded repositories:

- **hello-world** — a tiny repo, a couple of commits, good for trying the
  file browser, history, and blame views.
- **sample-service** — has an **open merge request** already waiting
  (`feature/add-health-check` → `main`) with a review comment, so you can
  see the diff/review flow without creating one yourself first.

Try creating your own repository or organization, opening a merge
request, adding a branch protection rule, or cloning over SSH
(`git clone ssh://git@127.0.0.1:2233/demo/hello-world.git` — register
your SSH key first, under the "SSH keys" page in the top nav).

## What's included

The core git-hosting platform: organizations, repositories, branch
protection (including named Merge Gate rules — required checks, required
human approvals), default/requested reviewers, merge requests + reviews +
inline comments, commit history/blame/diff, a branch/commit network
graph, code search, webhooks, SSH + HTTPS git access, personal access
tokens, forking, and the full audit log.

## What's *not* included in this quick demo

- **Agent Gateway sandbox validation** (the MCP tool that runs an
  AI-proposed change in an isolated Kubernetes Job) needs a real
  Kubernetes cluster, which this bundle doesn't provision. Every other
  feature works normally. `APP_VALIDATION_IMAGE_ALLOWLIST` is set in
  `docker-compose.demo.yml` to three public images; that list does not
  replace the cluster.
- **Observability** (OpenObserve/OTLP tracing) and **object storage**
  (MinIO) aren't started — neither is required for the application to
  run; they exist in the full contributor dev stack for
  tracing/blob-storage work that's out of scope for a quick look.
- **Multi-node / geo-replication** features (`APP_REGION_ROLE`, read
  replicas) — this bundle runs a single `server` instance.

## Offline embedding bundle

The packaged demo defaults to `APP_INTELLIGENCE_ENABLED=false`, so it starts
without requiring model files. To demonstrate semantic search, provision the
`multilingual-e5-small` bundle on the host and start with:

```sh
export APP_EMBEDDING_MODEL_HOST_DIR=/absolute/path/to/multilingual-e5-small
export APP_INTELLIGENCE_ENABLED=true
export APP_INTELLIGENCE_BACKFILL_MODE=off
docker compose -f docker-compose.demo.yml up -d --build
```

The directory must contain `onnx/model.onnx` (or `model.onnx`) and
`tokenizer.json`, `config.json`, `special_tokens_map.json`, and
`tokenizer_config.json`. The configured container path is
`/opt/platform/models/multilingual-e5-small`. A missing or incomplete bundle
is reported as an actionable startup/inference error; there is no
Hugging Face or other network fallback.

**Memory, once this is on** (real numbers, `docs/sizing.md`): idle-but-loaded
(`APP_INTELLIGENCE_BACKFILL_MODE=off`, no corpus replay) adds roughly ~210 MB
`RssAnon` on top of the ~60 MB idle baseline — call it ~270 MB total for
`server`, not the 90-140 MB this doc's own Prerequisites section quotes for
the default (intelligence-disabled) configuration. Turning backfill *on*
(replaying an existing corpus into the semantic index) is a real,
data-dependent workload on top of that: the bounded demo profile
(`APP_EMBEDDING_INTRA_THREADS=4`, `APP_EMBEDDING_BATCH_SIZE=1` — the
server's own compiled-in defaults, `min(host CPUs, 4)` and `1`
respectively; this compose file doesn't override either) reached ~0.9-1.1
GB `VmRSS` and stayed flat; an *uncapped* profile (unbounded threads and
batch size) reached 13 GB in ~90 seconds in that same measurement. A
`server` process using well over 1 GB with intelligence enabled is expected,
not a leak — see `docs/sizing.md` for the full formula and the resource
controls (`APP_EMBEDDING_INTRA_THREADS`, `APP_EMBEDDING_BATCH_SIZE`,
`APP_INDEX_BACKFILL_CONCURRENCY`) that keep it bounded.

### Alternative: `:server-intelligence` image (model baked in)

Provisioning a host directory is the only option for the plain `:server`
image, but the same bundle ([intfloat/multilingual-e5-small][e5-small],
MIT-licensed) can also be baked directly into the image, so no host
directory or volume mount is needed at all. The Docker Hub image
`anatolse/entegit:server-intelligence` (built from this repo's `Dockerfile`,
`runtime-intelligence` target) already has it at
`/opt/platform/models/multilingual-e5-small`. To use it:

1. In `docker-compose.demo.yml`'s `server` service, change `image:` to
   `anatolse/entegit:server-intelligence`.
2. **Delete** the `${APP_EMBEDDING_MODEL_HOST_DIR:-./data/embedding-model}:/opt/platform/models/multilingual-e5-small:ro`
   volume line entirely — a mount at that path, even of an empty directory,
   shadows the image's own baked-in bundle (this is exactly what produces
   "failed to load the offline embedding model bundle" even though the
   image already has the model).
3. `export APP_INTELLIGENCE_ENABLED=true APP_INTELLIGENCE_BACKFILL_MODE=off`
   and `docker compose -f docker-compose.demo.yml up -d` as usual (no
   `--build` needed if you're pulling the published tag rather than
   building locally).

To build it yourself instead of pulling: `docker build --target
runtime-intelligence -t anatolse/entegit:server-intelligence .` (the plain
`docker build .`/`docker compose build`, with no `--target`, still produces
the small base `runtime` image — see the Dockerfile's own comment on why
that pin matters).

[e5-small]: https://huggingface.co/intfloat/multilingual-e5-small

## Configuring

Everything below is set via `environment:` in `docker-compose.demo.yml`.
The `server` service reads every `APP_*`-prefixed variable
(`apps/server/src/config.rs::AppConfig`); the `web` service reads
`API_BASE_URL`/`KEYCLOAK_ISSUER`/`KEYCLOAK_CLIENT_ID`/`SSH_CLONE_HOST`
at **container start** (`web/docker-entrypoint.sh` generates a real
`/config.json` from them, fetched by the app before it renders — real
Docker Hub feedback: this used to only be changeable by rebuilding the
image with different `--build-arg` values, which a self-hoster with
only the published image has no source to do at all).

| What | Where | Notes |
|---|---|---|
| Ports (web/API/SSH/Postgres/Keycloak/Kafka/Vault) | `web/nginx.conf`'s `listen`, and each service's own bound port | Changing a port means updating it in the service's own bind, `server`'s `APP_KEYCLOAK_JWKS_URL`/`APP_GIT_CLONE_BASE_URL`, and `web`'s matching `environment:` variable (above) — no rebuild needed for that last one any more. See "Why host networking?" for why these have to stay in lock-step. |
| Demo login / seeded content | `demo/seed-demo-data.sh` | Edit and re-run (`docker compose -f docker-compose.demo.yml run --rm seed`) to change what gets seeded. It's idempotent — re-running after the `demo` org already exists is a no-op. |
| Passwords/secrets (Postgres, Vault root token, Keycloak admin) | `docker-compose.demo.yml`'s `environment:` blocks | These are fixed **dev-mode defaults**, identical to the ones the contributor dev stack uses (`./docker-compose.yml`) — fine for a local demo, not for anything internet-facing. If you expose this beyond your own machine, change them. |
| Offline embedding bundle | `APP_EMBEDDING_MODEL_HOST_DIR` mounted read-only into `server`, or switch to the `anatolse/entegit:server-intelligence` image (model baked in, no mount) | Required only when `APP_INTELLIGENCE_ENABLED=true`; see "Offline embedding bundle" above for both options. |
| Reaching the server under a non-loopback name | `APP_MCP_ALLOWED_HOSTS` | `POST /mcp` (the MCP tool endpoint) accepts only the `Host` header values listed here — `localhost,127.0.0.1,::1` by default. Reachable via a real domain, a LAN IP, or a port-forward instead? Every `/mcp` call fails with "disallowed Host header" until that name is added: `APP_MCP_ALLOWED_HOSTS="localhost,127.0.0.1,::1,your-host:8080" docker compose -f docker-compose.demo.yml up -d`. |
| Data persistence | Named volumes `egp_postgres_data`, `egp_redpanda_data`, `egp_repo_data` | `docker compose -f docker-compose.demo.yml down` keeps them (restart picks up where you left off); add `-v` to wipe everything and start fresh. |

## Why host networking?

`keycloak`, `server`, and `web` in `docker-compose.demo.yml` run with
`network_mode: host` instead of Compose's usual bridge network +
published ports. This is a real correctness requirement, not a
shortcut: Keycloak stamps a JWT's `iss` claim with whatever host:port
the *browser* used to reach it, and `apps/server` checks that claim for
an **exact string match** against the URL it fetches Keycloak's signing
keys from. On a bridge network those would be two different addresses
(a published host port for the browser, a service DNS name for the
container) — logins would fail on the very first authenticated API
call. Host networking makes `127.0.0.1:8081` mean the same thing
everywhere, so this problem doesn't come up.

`postgres`, `redpanda`, and `vault` have no such constraint — only
`server` itself (also on host networking) ever needs to reach them —
so each instead publishes its port bound explicitly to `127.0.0.1`
(`ports: ["127.0.0.1:5432:5432"]` and so on), not Docker's own default
of every interface on the host. That default used to mean this bundle's
dev-mode Postgres credentials, Vault root token, and unauthenticated
Kafka broker were reachable by anything else on the same network —
closed now, with no change to how `server` reaches any of them.

The trade-off on the three still using host networking: it's a
Linux-native Docker feature. If you're on Docker Desktop for Mac or
Windows, run this inside a Linux VM (WSL2 on Windows is a good option)
rather than directly.

## Publishing to Docker Hub

All images publish under **one** Docker Hub repository
(`anatolse/entegit`), distinguished by tag, not separate repositories.
`build_and_push.sh` builds and pushes all six tags in one run. It builds
every image before the first push, so a failed build pushes nothing:

```sh
podman login docker.io          # or: docker login, and CONTAINER_ENGINE=docker
./build_and_push.sh
```

`docker-compose.demo.yml` has `build:` blocks only for `server` and `web`.
Use it to run the stack from this checkout, not to publish: publishing goes
through the script.

Anyone can then run the demo **without cloning this repo or building
anything locally** — see the Docker Hub repository's own description for
a fully self-contained `docker-compose.yml` (registry images only, no
local `build:` blocks) plus the handful of small support files
(Keycloak realm import, seed script) it needs alongside it. Database
migrations don't need a repo clone either — `db/changelogs/` is baked
into the `:server` image itself at `/db-changelogs`, extractable with:

```sh
docker create --name entegit-extract anatolse/entegit:server
docker cp entegit-extract:/db-changelogs ./db-changelogs
docker rm entegit-extract
```

To customize the web build's baked-in URLs before publishing (e.g. if
you're hosting this somewhere other than `127.0.0.1`), pass build args:

```sh
docker compose -f docker-compose.demo.yml build web \
  --build-arg VITE_API_BASE_URL=http://your-host:8080 \
  --build-arg VITE_KEYCLOAK_ISSUER=http://your-host:8081/realms/platform
```
(and set the matching `server` environment values and `keycloak/realm-export.json`
client `redirectUris`/`webOrigins` to match — see "Why host networking?"
above for why these all have to agree.)

## About the `server` image

`anatolse/entegit:server`'s runtime image is built `FROM scratch` — no package
manager, no OS distribution at all — just the compiled binary, `git`
(which it shells out to for every git-protocol operation), the real
repo-creation hooks git runs, and the exact files those actually need
(collected via `ldd` at build time, not guessed). This means:

- **No `docker exec -it server sh`** in the useful sense — the only
  shell present is a static BusyBox `/bin/sh`, included because git's
  own repo-creation hooks are real `#!/bin/sh` scripts (not because this
  image ships a general-purpose shell environment). For debugging, use
  `docker compose -f docker-compose.demo.yml logs server` first.
- It's **not fully statically linked** — a real, checked constraint, not
  an oversight: `crates/intelligence`'s embedding-model dependency (ONNX
  Runtime bindings) ships no prebuilt binaries for musl, the usual path
  to a fully static Rust binary. See the `Dockerfile`'s own doc comment
  for the full story.

## Troubleshooting

- **Keycloak takes a couple of minutes to become healthy on first
  start** — this is normal (JVM boot + realm import); `docker compose
  ... ps` will show it as `starting` until then, and `server`/`seed`
  correctly wait for it.
- **Login redirects but then every API call 401s** — almost always the
  `iss`-mismatch problem described above (a port was changed in only
  some of the places listed in "Configuring"). Check `server`'s logs for
  `"unexpected iss"`.
- **`seed` service fails on `git push`** — check `docker compose ...
  logs server` first; a common cause is the `server` container not
  being fully ready despite reporting healthy (rare, but the healthcheck
  only proves `/healthz` responds, not that Postgres migrations already
  landed — re-run `docker compose -f docker-compose.demo.yml run --rm
  migrate` if so).

## Stopping / cleaning up

```sh
docker compose -f docker-compose.demo.yml down       # stop, keep data
docker compose -f docker-compose.demo.yml down -v     # stop, wipe all data
```

