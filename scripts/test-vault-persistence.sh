#!/bin/sh
# Proves, with the real Vault image, that the Vault of the dev stack (k8s/dev-stack/vault.yaml) keeps its key-encryption key across a
# restart, unseals itself, and does not make a new key when the old one is gone. Uses podman (or docker) and a temporary directory;
# touches no running Vault.
#
# Usage: scripts/test-vault-persistence.sh [--ephemeral]
#   --ephemeral  run the same steps WITHOUT the volume (what `vault server -dev` did); the test must FAIL: it is the red of this test.
set -eu
ENGINE="${CONTAINER_ENGINE:-podman}"
command -v "$ENGINE" >/dev/null 2>&1 || ENGINE=docker
HERE="$(cd "$(dirname "$0")" && pwd)"
MANIFEST="$HERE/../k8s/dev-stack/vault.yaml"
PORT="${TEST_VAULT_PORT:-18201}"
IMAGE="${VAULT_IMAGE:-docker.io/hashicorp/vault:1.18}"
EPHEMERAL=0; [ "${1:-}" = "--ephemeral" ] && EPHEMERAL=1
WORK="$(mktemp -d)"; NAME="vault-persist-test-$$"
trap '"$ENGINE" rm -f "$NAME-server" "$NAME-boot" >/dev/null 2>&1 || true; rm -rf "$WORK"' EXIT
fail() { echo "FAIL: $*" >&2; "$ENGINE" logs "$NAME-boot" 2>&1 | tail -8 >&2 || true; exit 1; }

python3 - "$MANIFEST" "$WORK" <<'PY'
import sys, yaml
docs = list(yaml.safe_load_all(open(sys.argv[1])))
config = next(d for d in docs if d["kind"] == "ConfigMap")["data"]
for name, text in config.items():
    open(f"{sys.argv[2]}/{name}", "w").write(text)
deployment = next(d for d in docs if d["kind"] == "Deployment")
command = next(c for c in deployment["spec"]["template"]["spec"]["containers"] if c["name"] == "vault")["command"]
open(f"{sys.argv[2]}/server.sh", "w").write(command[2] + "\n")
PY
mkdir -p "$WORK/data"
VOLUME="-v $WORK/data:/vault/file:z"; [ "$EPHEMERAL" = 1 ] && VOLUME=""
start() {
  "$ENGINE" rm -f "$NAME-server" "$NAME-boot" >/dev/null 2>&1 || true
  "$ENGINE" run -d --name "$NAME-server" --network host --cap-add IPC_LOCK -e VAULT_PORT="$PORT" -e VAULT_DISABLE_MLOCK=true $VOLUME \
    -v "$WORK/vault.hcl:/vault/config/vault.hcl:Z" -v "$WORK/server.sh:/server.sh:Z" "$IMAGE" sh /server.sh >/dev/null
  "$ENGINE" run -d --name "$NAME-boot" --network host -e VAULT_PORT="$PORT" -e BOOTSTRAP_INTERVAL=1 $VOLUME \
    -v "$WORK/bootstrap.sh:/bootstrap.sh:Z" "$IMAGE" sh /bootstrap.sh >/dev/null
}
api() { curl -s -m 5 -H "X-Vault-Token: platform-dev-root-token" "$@"; }
wait_ready() {
  i=0
  until [ "$(curl -s -m 2 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/v1/sys/health" 2>/dev/null)" = 200 ] && api "http://127.0.0.1:$PORT/v1/transit/keys/platform-secrets-kek" | grep -q '"name"'; do
    i=$((i + 1)); [ "$i" -gt 60 ] && fail "the Vault did not become ready (unsealed, platform token, KEK) in 60 s"; sleep 1
  done
}
PLAIN="$(printf 'a data-encryption-key' | base64)"

echo "1. a new Vault initializes, unseals itself and makes the KEK"
start; wait_ready
CIPHER="$(api -X POST -d "{\"plaintext\":\"$PLAIN\"}" "http://127.0.0.1:$PORT/v1/transit/encrypt/platform-secrets-kek" | jq -r .data.ciphertext)"
[ -n "$CIPHER" ] && [ "$CIPHER" != null ] || fail "could not wrap with the KEK"

echo "2. after a restart of both containers the same KEK unwraps what it wrapped"
start; wait_ready
BACK="$(api -X POST -d "{\"ciphertext\":\"$CIPHER\"}" "http://127.0.0.1:$PORT/v1/transit/decrypt/platform-secrets-kek" | jq -r .data.plaintext)"
[ "$BACK" = "$PLAIN" ] || fail "the KEK did not survive the restart: the wrapped key cannot be unwrapped (got '$BACK')"

echo "3. a KEK that is gone is not made again silently"
api -X POST -d '{"deletion_allowed":true}' "http://127.0.0.1:$PORT/v1/transit/keys/platform-secrets-kek/config" >/dev/null
api -X DELETE "http://127.0.0.1:$PORT/v1/transit/keys/platform-secrets-kek" >/dev/null
sleep 5
if api "http://127.0.0.1:$PORT/v1/transit/keys/platform-secrets-kek" | grep -q '"name"'; then fail "a new KEK was created over a missing one"; fi
"$ENGINE" logs "$NAME-boot" 2>&1 | grep -q "NOT creating a new one" || fail "the bootstrap did not say that it refuses to create a new KEK"

echo "PASS: the KEK survives a restart, the Vault unseals itself, and a lost KEK is reported, not replaced"
