# Builds the `server` binary (apps/server), then packages it into a
# `FROM scratch` runtime image: no package manager, no OS distribution at
# all — just the binary, `git` (apps/server shells out to it for every
# git-protocol operation — crates/git/src/git_binary.rs — so "no OS"
# means no *unnecessary* OS, not no `git`), the real repo-creation hooks
# `git` runs (which turned out to need a real `/bin/sh` and `curl` of
# their own — see the hook-collection step below for why, found by
# actually pushing to the built image, not assumed), CA certificates for
# outbound TLS, and every shared library any of those actually needs,
# collected via `ldd` rather than guessed or hand-maintained.
#
# **Not fully statically linked, and that's a real, checked constraint,
# not an oversight**: `crates/intelligence`'s `fastembed` dependency pulls
# in `ort-sys` (ONNX Runtime bindings), which ships prebuilt binaries only
# for glibc targets — building against musl (the usual path to a fully
# static Rust binary) fails outright (`ort-sys: no prebuilt binaries
# available for target x86_64-unknown-linux-musl`, confirmed by actually
# trying it, not assumed). Building ONNX Runtime itself from source for
# musl would be its own large, fragile undertaking, out of proportion to
# what this Dockerfile is for. So: glibc, dynamically linked, and the
# final `FROM scratch` stage copies in the *exact* files the binary,
# `git`, and its hooks were actually observed to need — no package
# manager, no coreutils beyond the one static BusyBox binary the hooks'
# own shebang line needs, nothing beyond what's actually required — just
# not a fully static single binary.
#
# **Builder base is Debian trixie, not bookworm — also a checked, not
# guessed, constraint**: `ort-sys`'s prebuilt binary references glibc
# 2.38+ symbols (`__isoc23_strtoull` and friends, real ISO-C23 additions)
# that bookworm's glibc 2.36 doesn't have — linking fails outright with
# "undefined symbol", confirmed by actually trying `rust:1.97-slim-bookworm`
# first, not assumed. `rootfs`'s own `ldd`-collected `git`/shared-library
# set below is taken from this same trixie filesystem, so the final
# image's libraries are all trixie-glibc-compatible together, not a
# bookworm/trixie mix.

FROM docker.io/library/rust:1.98.1-slim-trixie AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential cmake pkg-config libssl-dev libsasl2-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY apps/server/Cargo.toml apps/server/Cargo.toml
COPY apps/agent-controller/Cargo.toml apps/agent-controller/Cargo.toml
COPY apps/model-gateway/Cargo.toml apps/model-gateway/Cargo.toml
COPY apps/xtask/Cargo.toml apps/xtask/Cargo.toml
COPY crates/adapter-contracts/Cargo.toml crates/adapter-contracts/Cargo.toml
COPY crates/agentgw/Cargo.toml crates/agentgw/Cargo.toml
COPY crates/architecture/Cargo.toml crates/architecture/Cargo.toml
COPY crates/auth/Cargo.toml crates/auth/Cargo.toml
COPY crates/agent-controller/Cargo.toml crates/agent-controller/Cargo.toml
COPY crates/common/Cargo.toml crates/common/Cargo.toml
COPY crates/git/Cargo.toml crates/git/Cargo.toml
COPY crates/intelligence/Cargo.toml crates/intelligence/Cargo.toml
COPY crates/metadata/Cargo.toml crates/metadata/Cargo.toml
COPY crates/model-core/Cargo.toml crates/model-core/Cargo.toml
COPY crates/rig-runtime/Cargo.toml crates/rig-runtime/Cargo.toml
COPY crates/plugin/Cargo.toml crates/plugin/Cargo.toml
COPY crates/search/Cargo.toml crates/search/Cargo.toml
COPY crates/secrets/Cargo.toml crates/secrets/Cargo.toml
COPY crates/spec/Cargo.toml crates/spec/Cargo.toml
COPY crates/storage/Cargo.toml crates/storage/Cargo.toml
COPY crates/test-support/Cargo.toml crates/test-support/Cargo.toml
COPY crates/verification-results/Cargo.toml crates/verification-results/Cargo.toml

COPY apps/server/src apps/server/src
COPY apps/agent-controller/src apps/agent-controller/src
COPY apps/model-gateway/src apps/model-gateway/src
COPY apps/xtask/src apps/xtask/src
COPY crates crates
# Baked in at a fixed path (not run automatically -- see DEMO.md/the
# Docker Hub description's own instructions) purely so this repo's
# schema migrations travel with the published `server` image itself,
# extractable via `docker cp`, rather than requiring a second published
# image or a clone of the source repo just to run `docker compose up`.
COPY db/changelogs db-changelogs

# Keep component builds independent: building only the controller or worker
# must not compile the much larger API server (and vice versa).
FROM builder AS server-builder
ARG APP_BUILD_GIT_SHA=unknown
ARG APP_BUILD_TIMESTAMP=unknown
RUN APP_BUILD_GIT_SHA="$APP_BUILD_GIT_SHA" APP_BUILD_TIMESTAMP="$APP_BUILD_TIMESTAMP" cargo build --release -p server

FROM builder AS managed-agents-builder
RUN cargo build --release -p agent-controller && \
    cargo build --release -p agent-controller --no-default-features --bin agent-worker

# The controller has no runtime need for the Rust validation toolchain. Keep
# its runtime as a tiny scratch image with only its observed shared libraries
# and trust store; compile it in the same trixie environment to avoid a newer
# host-glibc requirement leaking into the image.
RUN install -D /build/target/release/agent-controller /controller-rootfs/usr/local/bin/agent-controller && \
    for bin in /controller-rootfs/usr/local/bin/agent-controller; do \
      ldd "$bin" 2>/dev/null | awk '{print $3 ? $3 : $1}' | grep '^/' | while read -r lib; do \
        install -D "$lib" "/controller-rootfs$lib"; \
      done; \
    done && \
    install -D /etc/ssl/certs/ca-certificates.crt /controller-rootfs/etc/ssl/certs/ca-certificates.crt

FROM builder AS model-gateway-builder
RUN cargo build --release -p model-gateway
RUN install -D /build/target/release/model-gateway /gateway-rootfs/usr/local/bin/model-gateway && \
    ldd /build/target/release/model-gateway 2>/dev/null | awk '{print $3 ? $3 : $1}' | grep '^/' | while read -r lib; do \
      install -D "$lib" "/gateway-rootfs$lib"; \
    done
RUN install -D /etc/ssl/certs/ca-certificates.crt /gateway-rootfs/etc/ssl/certs/ca-certificates.crt

FROM server-builder AS server-rootfs

# Real `git`, from the exact same base distro as the builder (so its
# shared-library versions match what's already on this filesystem —
# collecting both binaries' dependencies from one consistent rootfs
# avoids a subtle version-mismatch that collecting from two different
# distros could introduce). `curl` and `busybox-static`: the repo hooks
# `crates/git::install_hook` writes at repo-creation time (pre-receive,
# post-receive, reference-transaction) are real `#!/bin/sh` scripts that
# call `curl` themselves (fencing/REF-mirroring callbacks to this same
# server's internal mTLS listener) -- found by hand, running the built
# image and pushing to it for real: git reported "pre-receive hook
# declined" with no server-side explanation, because the hook process
# itself couldn't even start (no `/bin/sh` to interpret its shebang).
# `busybox-static` is a single genuinely static binary (no shared
# libraries at all, confirmed via `ldd` reporting "not a dynamic
# executable") providing `sh` — not a second OS, just the one binary the
# hooks' shebang line needs.
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates curl busybox-static openssh-client \
    && rm -rf /var/lib/apt/lists/*

RUN install -D /build/target/release/server /rootfs/usr/local/bin/server && \
    mkdir -p /rootfs/db-changelogs && cp -a /build/db-changelogs/. /rootfs/db-changelogs/

# The official `liquibase/liquibase` image doesn't bundle a JDBC driver
# for any database (scripts/migrate.sh's own doc says so, and downloads
# one itself for local dev) -- baked in here at the same fixed path, for
# the same "ship everything the published :server image's own migration
# step needs, no source clone required" reason as db-changelogs above.
RUN mkdir -p /rootfs/liquibase-lib && \
    curl -sf -o /rootfs/liquibase-lib/postgresql-42.7.4.jar \
    https://repo1.maven.org/maven2/org/postgresql/postgresql/42.7.4/postgresql-42.7.4.jar

# `git`'s real work happens through /usr/lib/git-core/* (`git
# --exec-path`) -- git-remote-http(s)/git-http-backend in particular link
# against libcurl and its own dependency tree, well beyond what plain
# `git` itself needs -- confirmed by hand (`ldd` against every regular
# file in that directory, not assumed from just the top-level `git`
# binary). Most of that directory (~140 of its ~170 entries) is
# `git-<subcommand> -> git` symlinks, not separate binaries -- `cp -a`
# copies the whole tree (symlinks preserved as symlinks) so every one of
# those keeps resolving correctly; the loop below only needs to `ldd`
# the *real* files (`find -type f`, which excludes symlinks) to collect
# every shared library any of them actually needs.
# /usr/share/git-core/templates: `git init --bare` populates a fresh
# repo's `hooks/` directory from this template dir -- without it, `git
# init` still "succeeds" but silently never creates `hooks/` at all
# ("warning: templates not found" and nothing else), so
# `crates/git::install_hook`'s own `hooks/<name>` write then fails with a
# real ENOENT. Found by hand, running the built image against a real
# `POST /repos` call, not assumed.
RUN mkdir -p /rootfs/usr/lib && cp -a /usr/lib/git-core /rootfs/usr/lib/git-core && \
    mkdir -p /rootfs/usr/share/git-core && cp -a /usr/share/git-core/templates /rootfs/usr/share/git-core/templates && \
    install -D /usr/bin/git /rootfs/usr/bin/git && \
    install -D /usr/bin/curl /rootfs/usr/bin/curl && \
    install -D /usr/bin/ssh /rootfs/usr/bin/ssh && \
    install -D /bin/busybox /rootfs/bin/busybox && \
    ln -s busybox /rootfs/bin/sh && \
    for bin in /rootfs/usr/local/bin/server $(find /usr/lib/git-core -maxdepth 1 -type f) /usr/bin/git /usr/bin/curl /usr/bin/ssh; do \
      ldd "$bin" 2>/dev/null | awk '{print $3 ? $3 : $1}' | grep '^/' | while read -r lib; do \
        install -D "$lib" "/rootfs$lib"; \
      done; \
    done && \
    install -D /etc/ssl/certs/ca-certificates.crt /rootfs/etc/ssl/certs/ca-certificates.crt

# `scratch` starts with *no* directories at all, not even /tmp -- the
# server generates its internal-hooks mTLS material into a real OS temp
# dir at boot (`std::env::temp_dir()`, which reads `$TMPDIR`/falls back
# to `/tmp`) and panics if it doesn't exist. Found by hand, running the
# built image for real, not assumed.
# This runs inside the exact rootfs copied into both server runtime images. `ssh` resolves the
# current uid through `/etc/passwd` before it prints its version ("No user exists for uid 0" when
# there is no passwd file at all), and it opens /dev/null while starting up. The scratch rootfs has
# neither, so this check ships the minimal root account the runtime user needs and gives the check
# a temporary ordinary /dev/null, removed afterwards: the runtime image keeps relying on the
# container runtime's own /dev mount.
RUN mkdir -p /rootfs/etc && \
    printf 'root:x:0:0:root:/root:/bin/sh\n' > /rootfs/etc/passwd && \
    printf 'root:x:0:\n' > /rootfs/etc/group
RUN mkdir -p /rootfs/tmp /rootfs/data /rootfs/dev && \
    : > /rootfs/dev/null && \
    chroot /rootfs /usr/bin/ssh -V && \
    rm -rf /rootfs/dev

FROM scratch AS runtime

COPY --from=server-rootfs /rootfs/ /

# The embedding model is loaded only from `APP_EMBEDDING_MODEL_DIR`; the bundle
# is provisioned in the image or mounted read-only and is never downloaded
# by the server. `HOME=/tmp` remains available for runtime tooling that
# expects a writable temporary home.
ENV PATH=/usr/bin:/usr/local/bin:/bin \
    HOME=/tmp \
    APP_BIND_ADDR=0.0.0.0:8080 \
    APP_SSH_BIND_ADDR=0.0.0.0:2233 \
    APP_REPO_ROOT=/data/repos \
    APP_SSH_HOST_KEY_PATH=/data/ssh_host_key \
    APP_EMBEDDING_MODEL_DIR=/data/embedding-model

EXPOSE 8080 2233
ENTRYPOINT ["/usr/local/bin/server"]

FROM scratch AS runtime-controller
COPY --from=managed-agents-builder /controller-rootfs/ /
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/agent-controller"]

FROM scratch AS runtime-model-gateway
COPY --from=model-gateway-builder /gateway-rootfs/ /
USER 65532:65532
ENV APP_GATEWAY_BIND_ADDR=0.0.0.0:8081
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/model-gateway"]

FROM docker.io/library/rust:1.98.1-slim-trixie AS worker-base
# A coding attempt runs `cargo test` on this repository inside this image (the evidence test, REQ-ACI-015).
# Its crates need pkg-config and libssl-dev (openssl-sys) and g++ (libstdc++ at link time); without them
# the check never compiles and every evidence test is `unproven`, so no chain reaches the plan stage
# (live stand 2026-10-01, task 8.7). Probed in a throwaway container: these three, and no cmake, are enough.
# `make` is the fourth: the build script of rdkafka-sys runs `make libs`, and g++ does not bring it
# (live stand 2026-10-25, task 3.10: `cargo test -p agent-controller` failed there).
#
# Node.js/npm/Playwright: target repositories now also include web stacks (Strapi, Next.js) whose
# evidence test runs through `npm`, and whose e2e tests need a real browser. NodeSource's setup script
# is used because Trixie's own `nodejs` apt package lags behind the `engines` ranges these repos declare.
# Browsers and their OS libraries are baked in at build time via `playwright install --with-deps`, not
# fetched at container start -- the same build-has-network/runtime-doesn't precedent already used below
# for the embedding model. `PLAYWRIGHT_BROWSERS_PATH` is set to a world-readable path before install so
# the browsers land somewhere the non-root `worker` user (created after, below) can still read and run.
ENV PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates make pkg-config libssl-dev g++ curl \
    && curl -fsSL https://deb.nodesource.com/setup_22.x | bash - \
    && apt-get install -y --no-install-recommends nodejs \
    && corepack enable \
    && npm install -g playwright \
    && npx --yes playwright install --with-deps chromium firefox webkit \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 65532 --create-home --home-dir /home/worker worker \
    && chmod -R a+rX /opt/ms-playwright

# A check in a pod must not start from a cold `target`: the first `cargo test -p agent-controller` of every pod used to compile
# the whole dependency tree (rdkafka-sys, ring and aws-lc-sys among it) on a limited CPU (ops task 457de7ab). The dependencies are
# built here, once per change of Cargo.toml, Cargo.lock or vendor/, from the manifests alone: every member gets an empty `lib.rs` and a
# `main.rs`, so no source file of the repository is in this stage and a change of code does not rebuild the layer. Cargo compiles the
# vendored crates (the same `cargo test -p agent-controller` the evidence runs, so the features match) and the empty members; the real
# members are compiled on top of them when the check runs.
#
# Two things make the build reusable, both measured (experiments of 2026-10-26 on the repository, 235 crates, `cargo test -p
# agent-controller --no-run`: a different checkout path rebuilt 235 of 235, the same path with fresh files 111, the same path with aged
# vendored files 6, all workspace crates):
#  * the path. The sources are vendored (`.cargo/config.toml` replaces crates.io with `vendor/`), and cargo keys a vendored crate by its
#    path. The controller starts the worker with `AGENT_WORKER_WORKSPACE=/workspace` (an emptyDir), so the dependencies are built at that path;
#  * the age of the files. A build script is rerun when a file of its crate is newer than the last run, and a fresh clone is all new
#    files. The worker ages `vendor/` after the clone when `AGENT_WORKER_AGE_VENDORED_SOURCES` is `true` (set below).
FROM worker-base AS worker-warm-target
WORKDIR /workspace
COPY .cargo/config.toml .cargo/config.toml
COPY vendor vendor
COPY Cargo.toml Cargo.lock ./
COPY apps/server/Cargo.toml apps/server/Cargo.toml
COPY apps/agent-controller/Cargo.toml apps/agent-controller/Cargo.toml
COPY apps/model-gateway/Cargo.toml apps/model-gateway/Cargo.toml
COPY apps/xtask/Cargo.toml apps/xtask/Cargo.toml
COPY crates/adapter-contracts/Cargo.toml crates/adapter-contracts/Cargo.toml
COPY crates/agentgw/Cargo.toml crates/agentgw/Cargo.toml
COPY crates/architecture/Cargo.toml crates/architecture/Cargo.toml
COPY crates/auth/Cargo.toml crates/auth/Cargo.toml
COPY crates/agent-controller/Cargo.toml crates/agent-controller/Cargo.toml
COPY crates/common/Cargo.toml crates/common/Cargo.toml
COPY crates/git/Cargo.toml crates/git/Cargo.toml
COPY crates/intelligence/Cargo.toml crates/intelligence/Cargo.toml
COPY crates/metadata/Cargo.toml crates/metadata/Cargo.toml
COPY crates/model-core/Cargo.toml crates/model-core/Cargo.toml
COPY crates/rig-runtime/Cargo.toml crates/rig-runtime/Cargo.toml
COPY crates/plugin/Cargo.toml crates/plugin/Cargo.toml
COPY crates/pslc-reference/Cargo.toml crates/pslc-reference/Cargo.toml
COPY crates/search/Cargo.toml crates/search/Cargo.toml
COPY crates/secrets/Cargo.toml crates/secrets/Cargo.toml
COPY crates/spec/Cargo.toml crates/spec/Cargo.toml
COPY crates/storage/Cargo.toml crates/storage/Cargo.toml
COPY crates/test-support/Cargo.toml crates/test-support/Cargo.toml
COPY crates/verification-results/Cargo.toml crates/verification-results/Cargo.toml
ENV CARGO_TARGET_DIR=/opt/cargo-target
RUN for member in apps/*/ crates/*/; do \
      mkdir -p "$member/src" && : > "$member/src/lib.rs" && echo 'fn main() {}' > "$member/src/main.rs"; \
    done \
    && mkdir -p apps/agent-controller/src/bin && echo 'fn main() {}' > apps/agent-controller/src/bin/agent-worker.rs \
    && cargo test -p agent-controller -p server --no-run \
    && rm -rf "$CARGO_TARGET_DIR/debug/incremental" \
    && chmod -R a+rwX "$CARGO_TARGET_DIR"

FROM worker-base AS runtime-managed-agent-worker
COPY --from=managed-agents-builder /build/target/release/agent-worker /usr/local/bin/agent-worker
# The built dependencies of the stage above, writable by the worker user because cargo takes its locks and writes its fingerprints
# there. `CARGO_TARGET_DIR` is for every cargo of the pod. They are found only by a repository cloned at the workspace path of the
# worker (`/workspace`, set by the controller as AGENT_WORKER_WORKSPACE) whose `vendor/` the worker has aged.
COPY --from=worker-warm-target --chown=65532:65532 /opt/cargo-target /opt/cargo-target
ENV CARGO_TARGET_DIR=/opt/cargo-target \
    AGENT_WORKER_AGE_VENDORED_SOURCES=true
USER 65532:65532
WORKDIR /tmp
ENTRYPOINT ["/usr/local/bin/agent-worker"]

# ---------------------------------------------------------------------------
# Optional `:server-intelligence` variant -- identical to `runtime` above,
# plus the multilingual-e5-small embedding model baked in at
# APP_EMBEDDING_MODEL_DIR, so `APP_INTELLIGENCE_ENABLED=true` works with
# *no* volume mount at all ("а можно базовую модель зашить в образ?",
# пользователь, 2026-09). Kept as a separate final stage, built only when
# explicitly requested (`--target runtime-intelligence`), so the base
# `runtime` image above stays small and its build stays offline-safe --
# see DEMO.md and docker-compose.demo.yml's own `target: runtime` for why
# that pin matters (Docker/Buildx default to the *last* stage in the file
# when no `--target` is given, which would otherwise silently make every
# plain `docker build .` pull down this ~465MB model).
#
# intfloat/multilingual-e5-small is MIT-licensed (confirmed via
# https://huggingface.co/api/models/intfloat/multilingual-e5-small).
# Fetched here from huggingface.co at *build* time -- the same "the image
# build has internet access, the running container never does" precedent
# already used above for the Postgres JDBC driver.
FROM docker.io/library/debian:trixie-slim AS model-fetcher

RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# crates/intelligence::load_local_embedding_model reads exactly these five
# files (`onnx/model.onnx` preferred over a bare `model.onnx`, plus the
# four tokenizer JSON files at the bundle root) -- see its own doc comment.
RUN set -eu; \
    base=https://huggingface.co/intfloat/multilingual-e5-small/resolve/main; \
    mkdir -p /model/onnx; \
    curl -sfL -o /model/onnx/model.onnx "$base/onnx/model.onnx"; \
    curl -sfL -o /model/tokenizer.json "$base/tokenizer.json"; \
    curl -sfL -o /model/config.json "$base/config.json"; \
    curl -sfL -o /model/special_tokens_map.json "$base/special_tokens_map.json"; \
    curl -sfL -o /model/tokenizer_config.json "$base/tokenizer_config.json"

FROM runtime AS runtime-intelligence

COPY --from=model-fetcher /model /opt/platform/models/multilingual-e5-small

# Matches docker-compose.demo.yml's own override for the base image, so the
# baked-in bundle is found with zero compose changes -- just the image tag,
# `APP_INTELLIGENCE_ENABLED=true`, and (important) *not* bind-mounting
# anything on top of this path, since a mount here -- even an empty one --
# shadows the image's own baked-in files. See DEMO.md.
ENV APP_EMBEDDING_MODEL_DIR=/opt/platform/models/multilingual-e5-small
