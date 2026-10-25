# Managed coding worker image.
# The binary is copied by the release image build; the runtime contains only
# the tools required for an ephemeral checkout and repository-native checks,
# including make and a C/C++ compiler for native crates such as rdkafka-sys.
FROM rust:1.98.1-slim-trixie

USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential git ca-certificates pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY agent-worker /usr/local/bin/agent-worker
RUN chmod 0555 /usr/local/bin/agent-worker \
    && useradd --system --uid 65532 --create-home --home-dir /home/worker worker

USER 65532:65532
WORKDIR /tmp
ENTRYPOINT ["/usr/local/bin/agent-worker"]
