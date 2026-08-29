#!/bin/sh
# Seeds the public demo bundle (docker-compose.demo.yml) with a real org,
# two real repositories (real commits, a feature branch, and an open
# merge request with a review comment), and grants the Keycloak "demo"
# user (demo / Demo-Password-1!) real Owner standing on all of it — so
# logging in as "demo" through the real browser UI immediately shows
# real content, not an empty "no repositories yet" screen.
#
# Same idioms demo/scenario.sh already established (curl + jq against the
# real REST API, real `git` pushes over HTTPS using a Bearer token) —
# this is that pattern applied to seed a first-look demo rather than
# assert a test scenario. Idempotent: if the "demo" org already exists,
# this exits 0 immediately rather than erroring on the second run
# (`docker compose up` after the volumes already have a seeded database).
#
# Needs: curl, jq, git. Run after the `server` container is accepting
# connections (docker-compose.demo.yml's `seed` service depends on
# `server`'s healthcheck).

set -eu

BASE="${APP_BASE_URL:-http://127.0.0.1:8080}"
KEYCLOAK_TOKEN_URL="${KEYCLOAK_TOKEN_URL:-http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token}"
# Optional flags for the local HTTPS stand, e.g. `CURL_EXTRA_ARGS=-k`.
# Plain HTTP remains the default for existing demo invocations.
CURL_EXTRA_ARGS="${CURL_EXTRA_ARGS:-}"
GIT_EXTRA_ARGS="${GIT_EXTRA_ARGS:-}"
DEMO_USER_ID="11111111-1111-1111-1111-111111111111" # keycloak/realm-export.json's fixed "demo" user id

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

echo "== waiting for the server to accept connections =="
deadline=$(($(date +%s) + 60))
while ! curl $CURL_EXTRA_ARGS -sf -o /dev/null "$BASE/healthz"; do
  if [ "$(date +%s)" -ge "$deadline" ]; then
    echo "server never came up at $BASE" >&2
    exit 1
  fi
  sleep 1
done

echo "== fetching a real Keycloak-signed JWT (client_credentials, platform-server) =="
# Real Docker Hub feedback: `curl -sf ... | jq ...` as one pipeline meant
# a real connection failure (Keycloak container down/crashed) hit `set
# -e` on `curl`'s own non-zero exit *before* the explicit, helpful check
# below ever ran -- the script just died with a bare, unexplained numeric
# exit code. Splitting the fetch out lets both real failure modes ("could
# not reach Keycloak at all" vs. "reached it, but the response wasn't a
# token") get their own clear, actionable message.
if ! TOKEN_RESPONSE="$(curl $CURL_EXTRA_ARGS -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret)"; then
  echo "failed to reach Keycloak at $KEYCLOAK_TOKEN_URL -- is the keycloak container up and healthy?" >&2
  exit 1
fi
OWNER_TOKEN="$(echo "$TOKEN_RESPONSE" | jq -r '.access_token')"
if [ -z "$OWNER_TOKEN" ] || [ "$OWNER_TOKEN" = "null" ]; then
  echo "Keycloak responded, but not with a usable token: $TOKEN_RESPONSE" >&2
  exit 1
fi
AUTH="Authorization: Bearer $OWNER_TOKEN"

echo "== checking whether the demo org already exists =="
if curl $CURL_EXTRA_ARGS -sf "$BASE/orgs?flat=true" -H "$AUTH" | jq -e '.[] | select(.slug == "demo")' >/dev/null 2>&1; then
  echo "demo org already exists -- already seeded, nothing to do."
  exit 0
fi

echo "== 1. creating the 'demo' org =="
ORG_RESP="$(curl $CURL_EXTRA_ARGS -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"Demo Platform","slug":"demo"}')"
[ "$ORG_RESP" = "201" ] || { echo "POST /orgs -> $ORG_RESP (expected 201): $(cat "$WORKDIR/org.json")" >&2; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

echo "== 2. granting the real 'demo' Keycloak user Owner on it =="
curl $CURL_EXTRA_ARGS -sf -o /dev/null -X POST "$BASE/orgs/$ORG_ID/role-bindings" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d "{\"subject\":\"$DEMO_USER_ID\",\"role\":\"owner\"}"

seed_repo() {
  repo_leaf="$1"
  work="$WORKDIR/$repo_leaf"

  echo "== creating repository '$repo_leaf' =="
  repo_resp_file="$WORKDIR/$repo_leaf.json"
  status="$(curl $CURL_EXTRA_ARGS -s -o "$repo_resp_file" -w '%{http_code}' -X POST "$BASE/repos" \
    -H "$AUTH" -H 'Content-Type: application/json' \
    -d "{\"path\":\"$repo_leaf\",\"org_id\":\"$ORG_ID\"}")"
  [ "$status" = "201" ] || { echo "POST /repos ($repo_leaf) -> $status: $(cat "$repo_resp_file")" >&2; exit 1; }
  repo_id="$(jq -r '.id' "$repo_resp_file")"
  address="$(echo "$ORG_PATH" | tr '.' '/')/$repo_leaf"
  clone_url="$BASE/$address.git"

  git init -q -b main "$work"
  git -C "$work" config user.email "demo@platform.dev"
  git -C "$work" config user.name "Demo User"

  echo "$2" >"$work/README.md"
  git -C "$work" add README.md
  git -C "$work" commit -q -m "Initial commit"

  git -C "$work" remote add origin "$clone_url"
  git -C "$work" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin main

  printf '%s\n' "$repo_id"
}

echo "=== repo 1: hello-world ==="
HELLO_ID="$(seed_repo "hello-world" "# hello-world

A tiny starter repository for the Enterprise Git Platform demo.

Try:
- browsing this file's history (History tab)
- opening the merge request in \`sample-service\` for an example review flow
- creating your own branch and opening a merge request against \`main\`")"

WORK="$WORKDIR/hello-world"
cat >"$WORK/greet.sh" <<'EOF'
#!/bin/sh
echo "Hello from the Enterprise Git Platform demo!"
EOF
chmod +x "$WORK/greet.sh"
git -C "$WORK" add greet.sh
git -C "$WORK" commit -q -m "Add greet.sh"
git -C "$WORK" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin main

echo "=== repo 2: sample-service (with an open merge request) ==="
SAMPLE_ID="$(seed_repo "sample-service" "# sample-service

A slightly larger example repository, seeded with an open merge request
(see the Merge Requests tab) so you can see the diff/review/comment flow
without having to create one yourself first.")"

WORK="$WORKDIR/sample-service"
mkdir -p "$WORK/src"
cat >"$WORK/src/main.py" <<'EOF'
def handle(request):
    return {"status": "ok"}
EOF
git -C "$WORK" add src/main.py
git -C "$WORK" commit -q -m "Add a minimal request handler"
git -C "$WORK" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin main

git -C "$WORK" checkout -q -b feature/add-health-check
cat >"$WORK/src/main.py" <<'EOF'
def handle(request):
    return {"status": "ok"}


def health_check(request):
    return {"status": "healthy"}
EOF
git -C "$WORK" add src/main.py
git -C "$WORK" commit -q -m "Add a health_check endpoint"
git -C "$WORK" $GIT_EXTRA_ARGS -c "http.extraHeader=$AUTH" push -q origin feature/add-health-check

MR_RESP_FILE="$WORKDIR/mr.json"
status="$(curl $CURL_EXTRA_ARGS -s -o "$MR_RESP_FILE" -w '%{http_code}' -X POST "$BASE/repos/$SAMPLE_ID/merge-requests" \
  -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"source_branch":"feature/add-health-check","target_branch":"main","title":"Add a health_check endpoint","description":"Adds a simple health_check function alongside the existing handler."}')"
if [ "$status" = "201" ]; then
  MR_ID="$(jq -r '.id' "$MR_RESP_FILE")"
  curl $CURL_EXTRA_ARGS -sf -o /dev/null -X POST "$BASE/repos/$SAMPLE_ID/merge-requests/$MR_ID/reviews" \
    -H "$AUTH" -H 'Content-Type: application/json' \
    -d '{"state":"commented","body":"Looks good -- might be worth adding a status code too, but fine as a first pass."}'
else
  echo "warning: failed to open the sample merge request ($status): $(cat "$MR_RESP_FILE")" >&2
fi

echo
echo "== seed complete =="
echo "org: demo ($ORG_ID)"
echo "repos: hello-world ($HELLO_ID), sample-service ($SAMPLE_ID)"
echo "log in as demo / Demo-Password-1! to see them"
