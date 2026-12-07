# Install the demo on Linux

**English · [Русский](docs/ru/demo-install.md)**

Use Docker Engine with the Docker Compose v2 plugin. The demo uses host networking and fixed ports on Linux. Run it on an isolated development machine or VM with ports 2233, 5173, 5432, 8080, 8081, 8200, 9000 and 9092 available.

**Evaluation only.** The server and SSH use host networking and bind to `0.0.0.0`; keep the instance isolated from untrusted networks and check the firewall. The demo Vault runs in memory: a restart can invalidate previously encrypted model, mirror and registry credentials even when repository and database volumes survive. Do not use real private repositories or secrets here. Managed execution and Kubernetes validation are not provisioned. The seed container also needs internet access to install its tools.

## Get the demo bundle

Prefer the [verified evaluation release](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4). Download both files, `eap-demo.tar.gz` and `eap-demo.tar.gz.sha256`, into an empty working directory. Then run:

```sh
sha256sum -c eap-demo.tar.gz.sha256
mkdir eap-demo
tar -xzf eap-demo.tar.gz -C eap-demo
cd eap-demo
```

Continue only if the checksum prints `eap-demo.tar.gz: OK`. The [published smoke result](https://github.com/anatse/eap/actions/runs/47145456754) applies to that release, not to the current source tree. Alternatively, package a checkout using Git, Bash and tar:

```sh
git clone --depth 1 https://github.com/anatse/eap.git
cd eap
bash scripts/package-demo.sh > ../eap-demo.tar.gz
cd ..
mkdir eap-demo
tar -xzf eap-demo.tar.gz -C eap-demo
cd eap-demo
```

The current checkout uses mutable application image tags; this alternative is not the digest-pinned, smoke-verified release. Do not present it as verified without a new smoke run.

## Start the demo

```sh
docker compose -f docker-compose.demo.yml pull
docker compose -f docker-compose.demo.yml up -d --no-build
docker compose -f docker-compose.demo.yml ps -a
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS -o /dev/null http://127.0.0.1:5173/
```

Wait for `migrate`, `vault-init` and `seed` to exit with status 0. The published release pins the `server` and `web` images from [Docker Hub](https://hub.docker.com/r/anatolse/entegit) by digest. Its smoke run used anonymous pulls; network and registry availability can vary.

## Sign in and review

> **This release's compose bundle does not ship the IAM gateway yet.** The browser-facing sign-in flow described below (server-side tokens via the `iam-proxy` gateway, capability `browser-session-bff`) is deployed in the k8s dev-stack; wiring the gateway into this compose bundle is a tracked follow-up. See the deployment manual (RU), chapter 13, section "IAM-шлюз (iam-proxy)".

Open **https://127.0.0.1:5173** and sign in as `demo` with `Demo-Password-1!`. The browser-facing port is the IAM gateway (`iam-proxy`, oauth2-proxy in the k8s dev-stack): it performs the Keycloak OIDC flow server-side, keeps the access token in an HttpOnly session cookie, and injects `Authorization: Bearer` into `/api/*` requests -- the browser never sees a token, and identity comes from the backend (`GET /api/me`). The gateway is a swappable BFF implementation, not a hard dependency.

Open **Repositories**, select `demo/sample-service`, and choose **Merge requests** to inspect the seeded health-check change.

To clone over SSH, add your public key under **SSH keys** and copy the clone command from the `demo/hello-world` repository page. The SSH endpoint is `127.0.0.1:2233`. For HTTP cloning, create a personal access token and use it as the password when Git prompts -- machine clients (git, MCP, curl) talk to the backend on `127.0.0.1:8080` directly and must not go through the gateway port.

```sh
git clone http://127.0.0.1:8080/demo/hello-world.git
```

MCP clients use `https://127.0.0.1:8080/mcp` with a PAT Bearer token -- pointing them at the browser-facing port stops working by design (the gateway strips client-supplied Authorization headers).

If sign-in misbehaves after stand iterations (stale cookies), clear cookies for `127.0.0.1` in the browser once; sessions refresh automatically (cookie_refresh is deliberately shorter than the Keycloak access token lifespan) and any API 401 redirects to sign-in and back to the same page.

## Troubleshooting and optional configuration

- Check `docker --version`, `docker compose version`, disk space and available memory before starting. Docker Compose v1 and `podman-compose` are not supported for this bundle. The complete stack has not been newly sized in this restoration.
- If a service fails, inspect `docker compose -f docker-compose.demo.yml ps -a` and logs for that service; the one-shot init services should exit with code 0. Check the required ports and registry access before retrying. Do not share logs containing credentials.
- Keep the browser and Keycloak issuer at the documented loopback addresses; changing only one address can cause JWT issuer mismatch and HTTP 401.
- Semantic indexing is off by default. See the [offline model bundle guide](https://github.com/anatse/eap/blob/main/docs/offline-embedding-model-bundle.md) and [deployment manual (RU)](https://github.com/anatse/eap/blob/main/docs/ru/manual/13-devops-and-deployment.md) for additional configuration, registry, managed agents and sizing. They describe the current source, not a fully provisioned execution environment in this release.
- The [previous developer installation notes](https://github.com/anatse/eap/blob/120f0ead074ff9223f60fb4d98c3f1e399c427b4/DEMO.md) remain available for historical context, but their build commands are not the published installer instructions.

## Logs, stop and reset

```sh
docker compose -f docker-compose.demo.yml logs --tail 100 server web seed
docker compose -f docker-compose.demo.yml down
```

For a full reset, run `docker compose -f docker-compose.demo.yml down -v`. This deletes the demo repositories and database. A normal stop preserves repository/database volumes but not the in-memory Vault key; do not rely on it to preserve credentials. Port 8081 serves Keycloak. PostgreSQL, Vault and Kafka use 5432, 8200 and 9092 respectively. Keep the demo credentials inside the isolated instance.
