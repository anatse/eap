#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
tar -czf - -- docker-compose.demo.yml keycloak/realm-export.json db/changelogs demo/seed-demo-data.sh LICENSE DEMO.md docs/ru/demo-install.md
