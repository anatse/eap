#!/bin/bash

podman login docker.io -u anatolse@yandex.ru
# podman push localhost/anatolse/entegit:server docker.io/anatolse/entegit:server
# podman push localhost/anatolse/entegit:web docker.io/anatolse/entegit:web

podman compose -f docker-compose.demo.yml build
podman compose -f docker-compose.demo.yml push