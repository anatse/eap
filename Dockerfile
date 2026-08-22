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

FROM docker.io/library/rust:1.97-slim-trixie AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential cmake pkg-config libssl-dev libsasl2-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY apps/server/Cargo.toml apps/server/Cargo.toml
COPY apps/xtask/Cargo.toml apps/xtask/Cargo.toml
COPY crates/agentgw/Cargo.toml crates/agentgw/Cargo.toml
COPY crates/auth/Cargo.toml crates/auth/Cargo.toml
COPY crates/common/Cargo.toml crates/common/Cargo.toml
COPY crates/git/Cargo.toml crates/git/Cargo.toml
COPY crates/intelligence/Cargo.toml crates/intelligence/Cargo.toml
COPY crates/metadata/Cargo.toml crates/metadata/Cargo.toml
COPY crates/plugin/Cargo.toml crates/plugin/Cargo.toml
COPY crates/search/Cargo.toml crates/search/Cargo.toml
COPY crates/secrets/Cargo.toml crates/secrets/Cargo.toml
COPY crates/storage/Cargo.toml crates/storage/Cargo.toml
COPY crates/test-support/Cargo.toml crates/test-support/Cargo.toml

COPY apps/server/src apps/server/src
COPY apps/xtask/src apps/xtask/src
COPY crates crates
# Baked in at a fixed path (not run automatically -- see DEMO.md/the
# Docker Hub description's own instructions) purely so this repo's
# schema migrations travel with the published `server` image itself,
# extractable via `docker cp`, rather than requiring a second published
# image or a clone of the source repo just to run `docker compose up`.
COPY db/changelogs db-changelogs

RUN cargo build --release -p server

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
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates curl busybox-static \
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
    install -D /bin/busybox /rootfs/bin/busybox && \
    ln -s busybox /rootfs/bin/sh && \
    for bin in /rootfs/usr/local/bin/server $(find /usr/lib/git-core -maxdepth 1 -type f) /usr/bin/git /usr/bin/curl; do \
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
RUN mkdir -p /rootfs/tmp /rootfs/data

FROM scratch

COPY --from=builder /rootfs/ /

# HOME=/tmp: `crates/intelligence`'s embedding-model loader (`hf-hub`,
# fastembed's HuggingFace Hub client) resolves its own cache directory
# from `$HOME` and panics at boot if it's unset -- found by hand, running
# the built image for real. `/tmp` always exists and is writable (see
# above); nothing else in this image reads `$HOME` for anything else.
ENV PATH=/usr/bin:/usr/local/bin:/bin \
    HOME=/tmp \
    APP_BIND_ADDR=0.0.0.0:8080 \
    APP_SSH_BIND_ADDR=0.0.0.0:2233 \
    APP_REPO_ROOT=/data/repos \
    APP_SSH_HOST_KEY_PATH=/data/ssh_host_key

EXPOSE 8080 2233
ENTRYPOINT ["/usr/local/bin/server"]
