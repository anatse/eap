#!/bin/sh
# Pin the fix for the 2026-11-23 deploy failure: `podman save` archives written
# to /tmp died with "disk quota exceeded" (EDQUOT). /tmp on this dev host is a
# usrquota'd tmpfs -- systemd configures a per-user hard quota (12.1G at the
# time), and unrelated files legitimately held most of it, so the deploy failed
# whenever anything big already sat in /tmp. The deploy scripts must keep their
# archives on real disk instead: $APP_RUNTIME_DIR (what redeploy.sh always
# exports), /var/tmp standalone, APP_IMAGE_ARCHIVE_DIR to override.
#
# Exercises the artifact, not a copy (IMPLEMENTATION_PRINCIPLES §4b): both k8s
# deploy scripts run for real, end to end, with podman/kubectl/sudo/ctr stubbed
# on PATH -- the stubs record every `save -o <path>` and `import <path>` call,
# and the test fails if any archive path lands under /tmp or outside the
# expected directory.
#
# Usage: sh tests/redeploy_archive_paths.sh   (no cluster, no containers)
set -eu

repo_root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d /var/tmp/egp-archive-paths.XXXXXX)
runtime_dir=$work/runtime
override_dir=$work/override
mkdir -p "$runtime_dir" "$override_dir"
stub=$work/stubs
state=$work/state
mkdir -p "$stub" "$state"
cd "$repo_root"

# ---------------------------------------------------------------------------
# Stubs. Every one exits 0; the interesting ones log their arguments.
# `podman save --format oci-archive -o <archive> <image>` keeps the image last.
# ---------------------------------------------------------------------------
cat >"$stub/podman" <<'STUB'
#!/bin/sh
case "$1" in
    build) exit 0 ;;
    save)
        archive="" image="" prev=""
        for arg in "$@"; do
            [ "$prev" = "-o" ] && archive=$arg
            prev=$arg
        done
        image=$prev
        echo "save $archive" >>"$PODMAN_LOG"
        printf '%s\n' "$image" >"$STUB_STATE/current_image"
        exit 0 ;;
    *) exit 0 ;;
esac
STUB
cat >"$stub/sudo" <<'STUB'
#!/bin/sh
echo "sudo $*" >>"$SUDO_LOG"
if [ "$1" = ctr ]; then
    case "$5" in
        import) echo "import $6" >>"$CTR_LOG"; exit 0 ;;
        ls)
            img=$(cat "$STUB_STATE/current_image")
            echo "$img tag sha256:$(printf '%s' "$img" | cksum | tr -d ' ')"
            exit 0 ;;
        *) exit 0 ;;
    esac
fi
exit 0
STUB
cp "$stub/sudo" "$stub/ctr"
cat >"$stub/kubectl" <<'STUB'
#!/bin/sh
sub="" prev=""
for arg in "$@"; do
    case "$prev" in
        -n | --context) prev=$arg; continue ;;
    esac
    case "$arg" in
        -*) prev=$arg ;;
        *) sub=$arg; break ;;
    esac
done
case "$sub" in
    get)
        for arg in "$@"; do
            case "$arg" in
                node) echo "10.244.0.1" ;;
            esac
        done
        exit 0 ;;
    *) exit 0 ;;
esac
STUB
chmod +x "$stub/podman" "$stub/sudo" "$stub/ctr" "$stub/kubectl"

export PODMAN_LOG=$work/podman.log
export SUDO_LOG=$work/sudo.log
export CTR_LOG=$work/ctr.log
export STUB_STATE=$state

run_controller_up() {
    env PATH="$stub:$PATH" APP_CONTROLLER_TOKEN_REFRESH=0 \
        APP_AGENT_CONTROLLER_TOKEN=stub-controller-token \
        APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL=0123456789abcdef0123456789abcdef \
        APP_WORKER_REPOSITORY_URL=https://127.0.0.1:8080/git/test.git \
        APP_WORKER_MODEL_URL=http://127.0.0.1:11434/v1 \
        APP_WORKER_MODEL_API_KEY=stub-key \
        APP_WORKER_CHECK_COMMAND='cargo test' \
        "$@" sh "$repo_root/scripts/run-agent-controller-k8s.sh" up
}

run_gateway_up() {
    env PATH="$stub:$PATH" SKIP_MIGRATE=1 \
        "$@" sh "$repo_root/scripts/run-model-gateway-k8s.sh" up
}

fail() {
    echo "FAIL: $*" >&2
    echo "--- podman.log" >&2
    cat "$PODMAN_LOG" >&2 2>/dev/null || true
    echo "--- ctr.log" >&2
    cat "$CTR_LOG" >&2 2>/dev/null || true
    exit 1
}

expect_archive_paths_under() {
    expected_base=$1
    while IFS= read -r line; do
        path=${line#save }
        case "$path" in
            "$expected_base"/*.oci) : ;;
            *) fail "podman save wrote outside $expected_base: $path" ;;
        esac
        case "$path" in
            /tmp/*) fail "podman save wrote into /tmp: $path" ;;
        esac
    done <"$PODMAN_LOG"
    while IFS= read -r line; do
        path=${line#import }
        case "$path" in
            "$expected_base"/*.oci) : ;;
            *) fail "ctr import read outside $expected_base: $path" ;;
        esac
    done <"$CTR_LOG"
}

# 1. The redeploy.sh path: APP_RUNTIME_DIR is exported, archives land there.
: >"$PODMAN_LOG"; : >"$CTR_LOG"
run_controller_up APP_RUNTIME_DIR=$runtime_dir
[ "$(grep -c '^save ' "$PODMAN_LOG")" -eq 2 ] || fail "expected two podman save calls, got $(grep -c '^save ' "$PODMAN_LOG")"
expect_archive_paths_under "$runtime_dir"

# 2. APP_IMAGE_ARCHIVE_DIR overrides even when APP_RUNTIME_DIR is unset.
: >"$PODMAN_LOG"; : >"$CTR_LOG"
run_controller_up APP_IMAGE_ARCHIVE_DIR=$override_dir
expect_archive_paths_under "$override_dir"

# 3. The gateway script obeys the same rule.
: >"$PODMAN_LOG"; : >"$CTR_LOG"
run_gateway_up APP_RUNTIME_DIR=$runtime_dir
[ "$(grep -c '^save ' "$PODMAN_LOG")" -eq 1 ] || fail "expected one podman save call, got $(grep -c '^save ' "$PODMAN_LOG")"
expect_archive_paths_under "$runtime_dir"

rm -rf "$work"
echo "OK: deploy archives stay on real disk, never /tmp"
