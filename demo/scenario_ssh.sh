#!/bin/sh
# P3-6 live check: the SSH git transport, driven by the real `ssh`/
# `ssh-keygen` CLI against the actually-running server's real SSH
# listener (default port 2233) -- not the Rust test harness's in-process
# `russh` server, the real `./target/release/server` binary `run-demo.sh`
# already started.
#
# Usage: ./demo/scenario_ssh.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="http://127.0.0.1:8080"
SSH_HOST="127.0.0.1"
SSH_PORT=2233
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
cleanup() { rm -rf "$WORKDIR"; }
trap cleanup EXIT

SUFFIX="$(date +%s)$$"

git_ssh_command() {
  # -o IdentitiesOnly=yes: offer *only* the key given via -i, not
  # whatever else an ambient ssh-agent might hold -- otherwise "an
  # unregistered key is rejected" (step 5 below) could pass for the
  # wrong reason.
  echo "ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -i $1"
}

echo "== 0. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

echo "== 1. create a repo to clone/push over SSH =="
REPO_PATH="sshdemo-$SUFFIX"
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"$REPO_PATH\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }

echo "== 2. generate a real ed25519 keypair and register it via POST /ssh-keys =="
ssh-keygen -t ed25519 -N "" -C "demo-$SUFFIX" -f "$WORKDIR/id_ed25519" >/dev/null
PUBLIC_KEY="$(cat "$WORKDIR/id_ed25519.pub")"

REGISTER_RESP="$(curl -s -o "$WORKDIR/registered.json" -w '%{http_code}' -X POST "$BASE/ssh-keys" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg name "demo-laptop-$SUFFIX" --arg key "$PUBLIC_KEY" '{name: $name, public_key_openssh: $key}')")"
[ "$REGISTER_RESP" = "201" ] && ok "POST /ssh-keys -> 201" || { bad "POST /ssh-keys -> $REGISTER_RESP: $(cat "$WORKDIR/registered.json")"; exit 1; }
KEY_ID="$(jq -r '.id' "$WORKDIR/registered.json")"
KEY_FINGERPRINT="$(jq -r '.fingerprint' "$WORKDIR/registered.json")"
[ -n "$KEY_ID" ] && [ "$KEY_ID" != "null" ] && ok "registration returned a real id" || bad "no id in response: $(cat "$WORKDIR/registered.json")"
echo "$KEY_FINGERPRINT" | grep -q '^SHA256:' && ok "the server derived a real SHA256 fingerprint server-side" || bad "unexpected fingerprint: $KEY_FINGERPRINT"

echo "== 3. GET /ssh-keys lists the registered key =="
LIST_RESP="$(curl -sf "$BASE/ssh-keys" -H "Authorization: Bearer $OWNER_TOKEN")"
echo "$LIST_RESP" | jq -e --arg id "$KEY_ID" 'any(.[]; .id == $id)' >/dev/null \
  && ok "GET /ssh-keys really lists the newly registered key" || bad "key not in list: $LIST_RESP"

echo "== 4. clone + push over real SSH using the registered key =="
REMOTE_URL="ssh://git@$SSH_HOST:$SSH_PORT/$REPO_PATH.git"
CLONE_DIR="$WORKDIR/cloned"
GIT_SSH_COMMAND="$(git_ssh_command "$WORKDIR/id_ed25519")" git clone -q "$REMOTE_URL" "$CLONE_DIR" \
  && ok "git clone over real SSH with the registered key succeeded" \
  || { bad "git clone over SSH failed"; exit 1; }

git -C "$CLONE_DIR" symbolic-ref HEAD refs/heads/main
git -C "$CLONE_DIR" config user.email demo@example.com
git -C "$CLONE_DIR" config user.name Demo
echo "pushed over real ssh" > "$CLONE_DIR/f.txt"
git -C "$CLONE_DIR" add f.txt
git -C "$CLONE_DIR" commit -q -m "ssh demo commit"
GIT_SSH_COMMAND="$(git_ssh_command "$WORKDIR/id_ed25519")" git -C "$CLONE_DIR" push -q origin main \
  && ok "git push over real SSH with the registered key succeeded" \
  || { bad "git push over SSH failed"; exit 1; }

echo "== 5. a completely independent fresh SSH clone sees the pushed commit =="
SECOND_CLONE="$WORKDIR/second"
GIT_SSH_COMMAND="$(git_ssh_command "$WORKDIR/id_ed25519")" git clone -q "$REMOTE_URL" "$SECOND_CLONE" \
  && ok "second clone over SSH succeeded" || { bad "second clone over SSH failed"; exit 1; }
[ "$(cat "$SECOND_CLONE/f.txt")" = "pushed over real ssh" ] \
  && ok "the fresh clone really contains the pushed content" \
  || bad "unexpected content in fresh clone: $(cat "$SECOND_CLONE/f.txt" 2>&1)"

echo "== 6. an unregistered key is rejected =="
ssh-keygen -t ed25519 -N "" -C "unregistered-$SUFFIX" -f "$WORKDIR/id_unregistered" >/dev/null
UNREG_CLONE="$WORKDIR/unreg_clone"
if GIT_SSH_COMMAND="$(git_ssh_command "$WORKDIR/id_unregistered")" git clone -q "$REMOTE_URL" "$UNREG_CLONE" 2>"$WORKDIR/unreg_clone.err"; then
  bad "an unregistered key must not be accepted, but the clone succeeded"
else
  ok "an unregistered key was correctly rejected"
fi

echo "== 7. revoking the key rejects it immediately (no cache/TTL delay) =="
REVOKE_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE/ssh-keys/$KEY_ID" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$REVOKE_RESP" = "204" ] && ok "DELETE /ssh-keys/{id} -> 204" || bad "revoke -> $REVOKE_RESP"

AFTER_REVOKE_CLONE="$WORKDIR/after_revoke"
if GIT_SSH_COMMAND="$(git_ssh_command "$WORKDIR/id_ed25519")" git clone -q "$REMOTE_URL" "$AFTER_REVOKE_CLONE" 2>"$WORKDIR/after_revoke.err"; then
  bad "a revoked key must not be accepted, but the clone succeeded"
else
  ok "the revoked key was correctly rejected on the very next connection"
fi

LIST_AFTER_REVOKE="$(curl -sf "$BASE/ssh-keys" -H "Authorization: Bearer $OWNER_TOKEN")"
echo "$LIST_AFTER_REVOKE" | jq -e --arg id "$KEY_ID" 'any(.[]; .id == $id)' >/dev/null \
  && ok "the revoked key still appears in GET /ssh-keys (revoked, not deleted -- an owner can confirm it's really gone)" \
  || bad "revoked key vanished from the list entirely: $LIST_AFTER_REVOKE"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
