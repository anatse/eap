#!/bin/sh
# Moves the secrets of the platform from one Vault to another: re-wraps the data-encryption key (DEK) of every row of `secret`
# from the key-encryption key (KEK) of the OLD Vault to the KEK of the NEW one. The secret values themselves (the AES-GCM
# ciphertext) are not touched, and no DEK is ever written anywhere: it goes from one Vault to the other in memory.
#
# Use it once, when the Vault of a stand is replaced (for example the dev-mode Vault by the persistent one, k8s/dev-stack/vault.yaml),
# BEFORE the platform is switched to the new Vault. Rows the old Vault cannot unwrap (their KEK is already lost) are reported and
# left as they are: they cannot be saved, the secret has to be entered again.
#
# Usage:
#   OLD_VAULT_ADDR=http://127.0.0.1:8200 OLD_VAULT_TOKEN=... NEW_VAULT_ADDR=http://127.0.0.1:8201 NEW_VAULT_TOKEN=... \
#   DATABASE_URL=postgres://... scripts/migrate-vault-kek.sh [--dry-run]
#
#   --dry-run  unwrap with the old Vault only and count what could be moved; writes nothing anywhere.
#
# Needs: psql, curl, jq.
set -eu
DRY=0; [ "${1:-}" = "--dry-run" ] && DRY=1
KEK="${VAULT_KEK_NAME:-platform-secrets-kek}"
: "${OLD_VAULT_ADDR:?}" "${OLD_VAULT_TOKEN:?}" "${DATABASE_URL:?}"
if [ "$DRY" = 0 ]; then : "${NEW_VAULT_ADDR:?}" "${NEW_VAULT_TOKEN:?}"; fi
for tool in psql curl jq; do command -v "$tool" >/dev/null 2>&1 || { echo "$tool is required" >&2; exit 2; }; done

transit() { # addr token operation body
  curl -s -m 10 -H "X-Vault-Token: $2" -X POST -d "$4" "$1/v1/transit/$3/$KEK"
}

ROWS="$(psql "$DATABASE_URL" -At -F ' ' -c "SELECT id, wrapped_dek FROM secret ORDER BY created_at, id")"
UPDATES="$(mktemp)"; trap 'rm -f "$UPDATES"' EXIT
total=0; moved=0; unreadable=0
echo "BEGIN;" > "$UPDATES"
while read -r id wrapped; do
  [ -n "$id" ] || continue
  total=$((total + 1))
  plain="$(transit "$OLD_VAULT_ADDR" "$OLD_VAULT_TOKEN" decrypt "{\"ciphertext\":\"$wrapped\"}" | jq -r '.data.plaintext // empty')"
  if [ -z "$plain" ]; then
    unreadable=$((unreadable + 1)); echo "  secret $id: the old Vault cannot unwrap its key (lost); left as it is, enter the secret again"
    continue
  fi
  if [ "$DRY" = 1 ]; then moved=$((moved + 1)); continue; fi
  rewrapped="$(transit "$NEW_VAULT_ADDR" "$NEW_VAULT_TOKEN" encrypt "{\"plaintext\":\"$plain\"}" | jq -r '.data.ciphertext // empty')"
  [ -n "$rewrapped" ] || { echo "the new Vault could not wrap the key of secret $id; nothing was changed" >&2; exit 1; }
  check="$(transit "$NEW_VAULT_ADDR" "$NEW_VAULT_TOKEN" decrypt "{\"ciphertext\":\"$rewrapped\"}" | jq -r '.data.plaintext // empty')"
  [ "$check" = "$plain" ] || { echo "the new Vault does not unwrap the key of secret $id back to the same key; nothing was changed" >&2; exit 1; }
  echo "UPDATE secret SET wrapped_dek = '$rewrapped' WHERE id = '$id' AND wrapped_dek = '$wrapped';" >> "$UPDATES"
  moved=$((moved + 1))
done <<EOF
$ROWS
EOF
if [ "$DRY" = 1 ]; then
  echo "dry run: $total secrets, $moved could be moved, $unreadable cannot be unwrapped by the old Vault"
  exit 0
fi
echo "COMMIT;" >> "$UPDATES"
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -q -f "$UPDATES" > /dev/null
echo "moved $moved of $total secrets to the key-encryption key of $NEW_VAULT_ADDR; $unreadable could not be unwrapped by the old Vault"
