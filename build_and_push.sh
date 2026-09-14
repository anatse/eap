#!/bin/bash

# podman login docker.io -u anatolse@yandex.ru
# podman push localhost/anatolse/entegit:server docker.io/anatolse/entegit:server
# podman push localhost/anatolse/entegit:web docker.io/anatolse/entegit:web

podman compose -f docker-compose.demo.yml build
podman compose -f docker-compose.demo.yml push

# Optional `:server-intelligence` variant (embedding model baked in, see
# DEMO.md's "Alternative: :server-intelligence image"). Not a compose
# service -- docker-compose.demo.yml pins `server`'s build to the
# `runtime` target on purpose -- so it's built/pushed directly here.
podman build --target runtime-intelligence -t anatolse/entegit:server-intelligence .
podman push localhost/anatolse/entegit:server-intelligence docker.io/anatolse/entegit:server-intelligence