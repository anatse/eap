# Builds the web SPA (Vite/React) as a real production build, then
# serves the static output via nginx — the container image published to
# Docker Hub as `anatolse/entegit:web` (build_and_push.sh), consumed by docker-compose.demo.yml.
#
# `VITE_*` values below are still compiled INTO the bundle at build time
# (Vite has no runtime env-injection story for a plain static build) —
# they're the fallback `web/src/config.ts` uses if the real runtime
# override below is ever unavailable. **The real, supported way to
# reconfigure the *published* image is a runtime override, not a
# rebuild** (real Docker Hub feedback: a self-hoster with only the
# published image has no source to rebuild from at all) —
# `docker-entrypoint.sh`, run automatically by the base nginx image's own
# `/docker-entrypoint.d/` hook, generates `/config.json` from real
# container env vars (`API_BASE_URL`/`KEYCLOAK_ISSUER`/
# `KEYCLOAK_CLIENT_ID`/`SSH_CLONE_HOST`) at container *start*, and
# `config.ts` fetches it before the app ever renders. See
# DEMO.md's "Configuring" section for the real env vars to set.

FROM docker.io/library/node:22-bookworm-slim AS builder

WORKDIR /build
COPY web/package.json web/package-lock.json* ./
RUN npm ci

COPY web/ ./
# The user manual's single source is docs/ru/manual/ (repo root). `COPY
# web/` above does not reach it; place it where `scripts/sync-manual.mjs`
# would have (it then finds no `../docs` and no-ops). Bundled into the SPA
# by `src/manualContent.ts`.
COPY docs/ru/manual ./src/manual

# 127.0.0.1, not localhost -- see web/src/config.ts's own doc: Keycloak's
# `iss` claim is stamped from whichever literal host the browser used to
# reach it, and apps/server checks that claim for an exact string match.
ARG VITE_API_BASE_URL=http://127.0.0.1:8080
ARG VITE_KEYCLOAK_ISSUER=http://127.0.0.1:8081/realms/platform
ARG VITE_KEYCLOAK_CLIENT_ID=platform-web
ARG VITE_SSH_CLONE_HOST=127.0.0.1:2233
ENV VITE_API_BASE_URL=$VITE_API_BASE_URL \
    VITE_KEYCLOAK_ISSUER=$VITE_KEYCLOAK_ISSUER \
    VITE_KEYCLOAK_CLIENT_ID=$VITE_KEYCLOAK_CLIENT_ID \
    VITE_SSH_CLONE_HOST=$VITE_SSH_CLONE_HOST

RUN npm run build

FROM docker.io/library/nginx:1.27-alpine
COPY web/nginx.conf /etc/nginx/conf.d/default.conf
COPY --from=builder /build/dist /usr/share/nginx/html
COPY web/docker-entrypoint.sh /docker-entrypoint.d/40-generate-config-json.sh
RUN chmod +x /docker-entrypoint.d/40-generate-config-json.sh
EXPOSE 5173
