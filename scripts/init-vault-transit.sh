#!/bin/sh
# Enables Vault's `transit` secrets engine and creates the key-encryption
# key (KEK) the P1-11 `SecretStore` KMS-envelope implementation wraps every
# per-secret data-encryption-key (DEK) under (ARCHITECTURE.md §4.10). Dev
# mode's `vault server -dev` auto-unseals and auto-mounts a `secret/` KV
# engine, but never `transit`, and never a key -- both are provisioned
# here, not baked into the container image or compose startup, matching
# scripts/migrate.sh's and scripts/init-minio-bucket.sh's own "deliberate
# separate step" convention.
#
# No local `vault` binary is assumed -- the official `hashicorp/vault`
# image bundles it, so this runs it via the already-running `vault`
# container rather than requiring a second image or a host install.
#
# Usage: ./scripts/init-vault-transit.sh   (idempotent -- `vault secrets
# enable` and `vault write -f transit/keys/...` are both no-ops, not
# errors, when already enabled/present -- see the explicit
# already-exists check below for the former, since that one *does* exit
# non-zero on a repeat run, unlike `mc mb --ignore-existing`.)

set -eu

ENGINE="${CONTAINER_ENGINE:-podman}"
if ! command -v "$ENGINE" >/dev/null 2>&1; then
  ENGINE=docker
fi

CONTAINER="$("$ENGINE" ps --filter "name=vault" --format "{{.ID}}" | head -n1)"
if [ -z "$CONTAINER" ]; then
  echo "no running 'vault' container found -- is the dev stack up ('podman compose up')?" >&2
  exit 1
fi

VAULT_TOKEN="platform-dev-root-token"
export VAULT_TOKEN
run_vault() {
  "$ENGINE" exec -e VAULT_TOKEN="$VAULT_TOKEN" "$CONTAINER" vault "$@"
}

if run_vault secrets list -format=json | grep -q '"transit/"'; then
  echo "transit engine already enabled"
else
  run_vault secrets enable transit
fi

run_vault write -f transit/keys/platform-secrets-kek

echo "vault transit ready: key 'platform-secrets-kek'"
