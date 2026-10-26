#!/bin/sh
# Checks scripts/redeploy.sh against stub deploy scripts in a scratch git repository: nothing is built, loaded or restarted.
# Usage: scripts/verify-redeploy.sh [path to the redeploy.sh to check]   (default: the one next to this file)
set -eu

HERE=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
SCRIPT=${1:-$HERE/redeploy.sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/verify-redeploy.XXXXXX")
trap 'if [ -f "$WORK/runtime/server.pid" ]; then kill "$(cat "$WORK/runtime/server.pid")" 2>/dev/null || true; fi; rm -rf "$WORK"' EXIT

REPO=$WORK/repo
export APP_RUNTIME_DIR=$WORK/runtime
export REDEPLOY_HEARTBEAT=1
mkdir -p "$REPO/scripts" "$REPO/apps" "$REPO/crates" "$REPO/docs" "$REPO/k8s/dev-stack" "$APP_RUNTIME_DIR"
cp "$SCRIPT" "$REPO/scripts/redeploy.sh"
CALLS=$WORK/calls.log
: >"$CALLS"

cat >"$REPO/run-platform.sh" <<EOF
#!/bin/sh
echo "server \$1" >>"$CALLS"
case "\$1" in
  down) if [ -f "\$APP_RUNTIME_DIR/server.pid" ]; then kill "\$(cat "\$APP_RUNTIME_DIR/server.pid")" 2>/dev/null || true; rm -f "\$APP_RUNTIME_DIR/server.pid"; fi ;;
  up)
    if [ -f "$WORK/server-dies" ]; then
      sh -c 'exit 0' & echo \$! >"\$APP_RUNTIME_DIR/server.pid"; wait
    else
      sleep 300 >/dev/null 2>&1 & echo \$! >"\$APP_RUNTIME_DIR/server.pid"
    fi ;;
esac
EOF
cat >"$REPO/scripts/run-agent-controller-k8s.sh" <<EOF
#!/bin/sh
echo "agents \${APP_FOO:-unset}" >>"$CALLS"
[ ! -f "$WORK/agents-fail" ]
EOF
cat >"$REPO/scripts/run-model-gateway-k8s.sh" <<EOF
#!/bin/sh
echo "gateway" >>"$CALLS"
EOF
echo 'fn a() {}' >"$REPO/apps/a.rs"
echo 'fn b() {}' >"$REPO/crates/b.rs"
echo 'docs' >"$REPO/docs/readme.md"
echo 'gw: 1' >"$REPO/k8s/dev-stack/model-gateway.yaml"
echo 'ctl: 1' >"$REPO/k8s/dev-stack/agent-controller.yaml"
cat >"$WORK/redeploy.conf" <<'EOF'
redeploy_env() {
    if [ "$1" = agents ]; then
        export APP_FOO="${TEST_FOO:-one}"
    fi
}
EOF
export REDEPLOY_CONF=$WORK/redeploy.conf
(cd "$REPO" && git init -q . && git add -A && git -c user.name=t -c user.email=t@t commit -qm init)

fail=0
run() { (cd "$REPO" && sh scripts/redeploy.sh "$@" --no-pull) >"$WORK/last.out" 2>&1 || true; }
calls() { tr '\n' ',' <"$CALLS" | sed 's/,$//'; }
expect() { # NAME EXPECTED-CALLS
    got=$(calls)
    if [ "$got" = "$2" ]; then
        echo "ok   $1"
    else
        echo "FAIL $1: expected [$2], got [$got]"
        sed 's/^/     | /' "$WORK/last.out"
        fail=1
    fi
    : >"$CALLS"
}

run up
expect "first run deploys everything" "server down,server up,agents one,gateway"

run up
expect "second run with no change deploys nothing" ""

echo 'more docs' >>"$REPO/docs/readme.md"
run up
expect "a docs change deploys nothing" ""

echo 'fn b2() {}' >>"$REPO/crates/b.rs"
run up
expect "a change under crates deploys all three" "server down,server up,agents one,gateway"

echo 'gw: 2' >"$REPO/k8s/dev-stack/model-gateway.yaml"
run up
expect "a gateway manifest change deploys the gateway only" "gateway"

echo 'untracked' >"$REPO/apps/new_file.rs"
run up
expect "a new untracked file under apps deploys all three" "server down,server up,agents one,gateway"

export TEST_FOO=two
run up
expect "a changed setting of the agents deploys the agents only" "agents two"

TEST_FOO=three run status
if grep -q 'agents   settings changed' "$WORK/last.out"; then
    echo "ok   status names a settings change"
else
    echo "FAIL status names a settings change"; sed 's/^/     | /' "$WORK/last.out"; fail=1
fi
: >"$CALLS"

TEST_FOO=three run up --dry-run
expect "dry-run deploys nothing" ""
if grep -q 'agents: would deploy (settings changed)' "$WORK/last.out"; then
    echo "ok   dry-run says what it would deploy"
else
    echo "FAIL dry-run says what it would deploy"; sed 's/^/     | /' "$WORK/last.out"; fail=1
fi

kill "$(cat "$APP_RUNTIME_DIR/server.pid")"
sleep 1
run up
expect "a server that is not running is started even when nothing changed" "server down,server up"

touch "$WORK/agents-fail"
echo 'fn c() {}' >>"$REPO/apps/a.rs"
run up
expect "a failing component stops the run" "server down,server up,agents two"
if grep -q 'gateway  not run' "$WORK/last.out"; then
    echo "ok   the summary names what was not run"
else
    echo "FAIL the summary names what was not run"; sed 's/^/     | /' "$WORK/last.out"; fail=1
fi

rm -f "$WORK/agents-fail"
run up
expect "a failed component records nothing, so the next run retries it" "agents two,gateway"

run up --force agents
expect "--force deploys the named component although it is current" "agents two"

run up
expect "the state after --force is still current" ""

# A server that dies right after `up` (a port held by the old one) is a failure, and nothing is recorded for it.
touch "$WORK/server-dies"
echo 'fn d() {}' >>"$REPO/apps/a.rs"
run up
expect "a server that is not alive after up fails the run" "server down,server up"
if grep -q 'server   FAILED' "$WORK/last.out" && grep -q 'agents   not run' "$WORK/last.out"; then
    echo "ok   the summary says the server failed and the rest was not run"
else
    echo "FAIL the summary says the server failed and the rest was not run"; sed 's/^/     | /' "$WORK/last.out"; fail=1
fi
rm -f "$WORK/server-dies"
run up
expect "the failed server is retried, with the components after it" "server down,server up,agents two,gateway"

# The settings file beside the checkout is found when APP_RUNTIME_DIR is not set, and its directory becomes the runtime directory.
OUTER=$WORK/outer
mkdir -p "$OUTER"
cp -r "$REPO" "$OUTER/repo"
cat >"$OUTER/redeploy.conf" <<CONF
redeploy_env() {
    export APP_RUNTIME_DIR="$OUTER"
    export APP_FOO=from-parent
}
CONF
if [ -f "$APP_RUNTIME_DIR/server.pid" ]; then kill "$(cat "$APP_RUNTIME_DIR/server.pid")" 2>/dev/null || true; fi
: >"$CALLS"
(cd "$OUTER/repo" && env -u APP_RUNTIME_DIR -u REDEPLOY_CONF sh scripts/redeploy.sh up --no-pull) >"$WORK/last.out" 2>&1 || true
expect "the settings file in the parent of the checkout is used" "server down,server up,agents from-parent,gateway"
if [ -f "$OUTER/redeploy-state/agents" ] && [ ! -e "$OUTER/repo/redeploy-state" ]; then
    echo "ok   the state is kept beside the settings file, not in the checkout"
else
    echo "FAIL the state is kept beside the settings file, not in the checkout"; ls "$OUTER" "$OUTER/repo" | sed 's/^/     | /'; fail=1
fi
if [ -f "$OUTER/server.pid" ]; then kill "$(cat "$OUTER/server.pid")" 2>/dev/null || true; fi

# Without any settings file the run says so.
NONE=$WORK/none
mkdir -p "$NONE"
cp -r "$REPO" "$NONE/repo"
(cd "$NONE/repo" && env -u APP_RUNTIME_DIR -u REDEPLOY_CONF sh scripts/redeploy.sh status) >"$WORK/last.out" 2>&1 || true
if grep -q 'no settings file' "$WORK/last.out"; then
    echo "ok   a run without a settings file says so"
else
    echo "FAIL a run without a settings file says so"; sed 's/^/     | /' "$WORK/last.out"; fail=1
fi

if [ "$fail" -eq 0 ]; then
    echo "all checks passed"
else
    echo "some checks failed" >&2
    exit 1
fi
