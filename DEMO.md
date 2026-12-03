# Install the demo on Linux

**English · [Русский](docs/ru/demo-install.md)**

Use Docker Engine with the Docker Compose v2 plugin. The demo uses host networking and fixed ports on Linux. Run it on an isolated development machine or VM with ports 2233, 5173, 5432, 8080, 8081, 8200 and 9092 available.

## Get the demo bundle

The [releases page](https://github.com/anatse/eap/releases) is the place to check for a published bundle. If no release provides `eap-demo.tar.gz`, package it from the repository instead. Git and a POSIX-compatible shell with Bash and tar are required for this route.

```sh
git clone --depth 1 https://github.com/anatse/eap.git
cd eap
bash scripts/package-demo.sh > ../eap-demo.tar.gz
cd ..
mkdir eap-demo
tar -xzf eap-demo.tar.gz -C eap-demo
cd eap-demo
```

If you already downloaded a release bundle, only run the last three commands above from its directory.

## Start the demo

```sh
docker compose -f docker-compose.demo.yml pull
docker compose -f docker-compose.demo.yml up -d --no-build
docker compose -f docker-compose.demo.yml ps -a
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS -o /dev/null http://127.0.0.1:5173/
```

Wait for `migrate`, `vault-init` and `seed` to exit with status 0. The Compose file pins the `server` and `web` images from [Docker Hub](https://hub.docker.com/r/anatolse/entegit) by digest. Pulls work with an anonymous Docker Hub session.

## Sign in and review

Open http://127.0.0.1:5173 and sign in as `demo` with `Demo-Password-1!`. Open **Repositories**, select `demo/sample-service`, and choose **Merge requests** to inspect the seeded health-check change.

To clone over SSH, add your public key under **SSH keys** and copy the clone command from the `demo/hello-world` repository page. The SSH endpoint is `127.0.0.1:2233`. For HTTP cloning, create a personal access token and use it as the password when Git prompts.

```sh
git clone http://127.0.0.1:8080/demo/hello-world.git
```

## Logs, stop and reset

```sh
docker compose -f docker-compose.demo.yml logs --tail 100 server web seed
docker compose -f docker-compose.demo.yml down
```

For a full reset, run `docker compose -f docker-compose.demo.yml down -v`. This deletes the demo repositories and database. Port 8081 serves Keycloak. PostgreSQL, Vault and Kafka use 5432, 8200 and 9092 respectively. Keep the demo credentials inside the isolated instance.
