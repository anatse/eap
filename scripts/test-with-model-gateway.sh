#!/bin/sh
# Run the actual server launcher with an inert child, never the shared server or cluster.
set -eu
HERE=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT HUP INT TERM
mkdir "$WORK/bin"
cat > "$WORK/bin/kubectl" <<'STUB'
#!/bin/sh
printf '%s\n' "$*" >> "$CALLS"
case "${TOKEN_FAULT:-}" in
    missing) exit 1 ;;
    empty) exit 0 ;;
    invalid) printf '!!!' ;;
    *) printf '%s' 'fixture-service-token' | base64 ;;
esac
STUB
chmod +x "$WORK/bin/kubectl"
export PATH="$WORK/bin:$PATH" CALLS="$WORK/calls"
unset APP_MODEL_GATEWAY_URL APP_GATEWAY_SERVICE_TOKEN KUBE_CONTEXT MODEL_GATEWAY_NAMESPACE TOKEN_FAULT
: > "$CALLS"
sh "$HERE/with-model-gateway.sh" sh -c '[ -z "${APP_MODEL_GATEWAY_URL:-}" ] && [ -z "${APP_GATEWAY_SERVICE_TOKEN:-}" ]'
[ ! -s "$CALLS" ]

export APP_MODEL_GATEWAY_URL=http://127.0.0.1:18081 MODEL_GATEWAY_NAMESPACE=another-namespace KUBE_CONTEXT=fixture-context
sh "$HERE/with-model-gateway.sh" sh -c '[ "$APP_MODEL_GATEWAY_URL" = http://127.0.0.1:18081 ] && [ "$APP_GATEWAY_SERVICE_TOKEN" = fixture-service-token ]'
grep -qx -- '--context fixture-context -n another-namespace get secret model-gateway-control-plane -o jsonpath={.data.token}' "$CALLS"

: > "$CALLS"
APP_GATEWAY_SERVICE_TOKEN=explicit-token sh "$HERE/with-model-gateway.sh" sh -c '[ "$APP_GATEWAY_SERVICE_TOKEN" = explicit-token ]'
[ ! -s "$CALLS" ]
for fault in missing empty invalid; do
    if TOKEN_FAULT=$fault sh "$HERE/with-model-gateway.sh" sh -c 'touch "$CALLS.launched"' > "$WORK/out" 2>&1; then
        echo "launcher accepted $fault credential" >&2
        exit 1
    fi
    [ ! -e "$CALLS.launched" ]
    ! grep -q 'fixture-service-token' "$WORK/out"
done
echo 'server gateway environment: OK'
