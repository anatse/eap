#!/bin/sh
# Proves scripts/migrate-vault-kek.sh with two real throw-away Vaults (podman or docker) and a scratch database: the keys of the
# readable secrets move to the KEK of the new Vault and unwrap to the same key there, a row the old Vault cannot unwrap is left alone,
# and --dry-run changes nothing. Needs a Postgres reachable with TEST_PG_MAINTENANCE_URL (default postgres://platform:platform@127.0.0.1:5432).
#
# Usage: scripts/test-migrate-vault-kek.sh [path-of-the-script-to-test]   (the argument lets the red run test a broken copy)
set -eu
ENGINE="${CONTAINER_ENGINE:-podman}"; command -v "$ENGINE" >/dev/null 2>&1 || ENGINE=docker
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPT="${1:-$HERE/migrate-vault-kek.sh}"
IMAGE="${VAULT_IMAGE:-docker.io/hashicorp/vault:1.18}"
PG="${TEST_PG_MAINTENANCE_URL:-postgres://platform:platform@127.0.0.1:5432}"
OLD_PORT=18221; NEW_PORT=18231; TOKEN=test-root-token
DB="vault_migrate_test_$$"
cleanup() { "$ENGINE" rm -f "vmt-old-$$" "vmt-new-$$" "vmt-other-$$" >/dev/null 2>&1 || true; psql "$PG/postgres" -qc "DROP DATABASE IF EXISTS $DB" >/dev/null 2>&1 || true; }
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
vault_dev() { "$ENGINE" run -d --name "$1" --network host --cap-add IPC_LOCK -e VAULT_DEV_ROOT_TOKEN_ID=$TOKEN -e VAULT_DEV_LISTEN_ADDRESS=0.0.0.0:"$2" "$IMAGE" >/dev/null; }
api() { curl -s -m 5 -H "X-Vault-Token: $TOKEN" "$@"; }
ready() { i=0; until api "http://127.0.0.1:$1/v1/sys/health" -o /dev/null -w '%{http_code}' | grep -q 200; do i=$((i+1)); [ $i -gt 30 ] && fail "Vault on $1 did not start"; sleep 1; done
          api -X POST "http://127.0.0.1:$1/v1/sys/mounts/transit" -d '{"type":"transit"}' >/dev/null; api -X POST "http://127.0.0.1:$1/v1/transit/keys/platform-secrets-kek" >/dev/null; }
vault_dev "vmt-old-$$" $OLD_PORT; vault_dev "vmt-new-$$" $NEW_PORT; vault_dev "vmt-other-$$" 18241
ready $OLD_PORT; ready $NEW_PORT; ready 18241

psql "$PG/postgres" -qc "CREATE DATABASE $DB" >/dev/null
URL="$PG/$DB"
psql "$URL" -q -c "CREATE TABLE secret (id uuid PRIMARY KEY, ciphertext bytea NOT NULL, nonce bytea NOT NULL, wrapped_dek text NOT NULL, created_at timestamptz NOT NULL DEFAULT now())"
wrap() { api -X POST "http://127.0.0.1:$1/v1/transit/encrypt/platform-secrets-kek" -d "{\"plaintext\":\"$2\"}" | jq -r .data.ciphertext; }
unwrap() { api -X POST "http://127.0.0.1:$1/v1/transit/decrypt/platform-secrets-kek" -d "{\"ciphertext\":\"$2\"}" | jq -r '.data.plaintext // "unreadable"'; }
DEK1="$(printf 'dek-one-aaaaaaaaaaaaaaaaaaaaaaaaaa' | base64)"; DEK2="$(printf 'dek-two-bbbbbbbbbbbbbbbbbbbbbbbbbb' | base64)"; DEK3="$(printf 'dek-lost-cccccccccccccccccccccc' | base64)"
W1="$(wrap $OLD_PORT "$DEK1")"; W2="$(wrap $OLD_PORT "$DEK2")"; W3="$(wrap 18241 "$DEK3")"   # W3: wrapped under a KEK the old Vault does not have
for row in "11111111-1111-1111-1111-111111111111 $W1" "22222222-2222-2222-2222-222222222222 $W2" "33333333-3333-3333-3333-333333333333 $W3"; do
  set -- $row; psql "$URL" -q -c "INSERT INTO secret (id, ciphertext, nonce, wrapped_dek) VALUES ('$1', '\\x00', '\\x00', '$2')"
done
wrapped_of() { psql "$URL" -At -c "SELECT wrapped_dek FROM secret WHERE id = '$1'"; }
export OLD_VAULT_ADDR=http://127.0.0.1:$OLD_PORT OLD_VAULT_TOKEN=$TOKEN NEW_VAULT_ADDR=http://127.0.0.1:$NEW_PORT NEW_VAULT_TOKEN=$TOKEN DATABASE_URL="$URL"

echo "1. a dry run writes nothing"
sh "$SCRIPT" --dry-run | grep -q "3 secrets, 2 could be moved, 1 cannot" || fail "the dry run did not count 2 movable and 1 unreadable"
[ "$(wrapped_of 11111111-1111-1111-1111-111111111111)" = "$W1" ] || fail "the dry run changed a row"

echo "2. the readable keys move to the new KEK and unwrap there to the same key; the unreadable row stays"
OUT="$(sh "$SCRIPT")"; echo "$OUT" | grep -q "moved 2 of 3" || fail "unexpected summary: $OUT"
N1="$(wrapped_of 11111111-1111-1111-1111-111111111111)"; N2="$(wrapped_of 22222222-2222-2222-2222-222222222222)"
[ "$N1" != "$W1" ] && [ "$N2" != "$W2" ] || fail "a readable key was not re-wrapped"
[ "$(unwrap $NEW_PORT "$N1")" = "$DEK1" ] && [ "$(unwrap $NEW_PORT "$N2")" = "$DEK2" ] || fail "the new Vault does not unwrap a moved key to the same key"
[ "$(unwrap $OLD_PORT "$N1")" = unreadable ] || fail "the new wrapping is also readable by the old Vault (it was not re-wrapped under another KEK)"
[ "$(wrapped_of 33333333-3333-3333-3333-333333333333)" = "$W3" ] || fail "the unreadable row was changed"

echo "3. a second run has nothing readable left to move"
sh "$SCRIPT" | grep -q "moved 0 of 3" || fail "a second run moved something"
echo "PASS: keys are re-wrapped to the new KEK unchanged, unreadable rows are left alone, a dry run writes nothing"
