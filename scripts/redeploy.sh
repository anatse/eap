#!/bin/sh
# Rebuilds and restarts the dev stand, but only the parts whose inputs changed since their last successful deploy.
#
# Usage: scripts/redeploy.sh [status | up [server] [agents] [gateway] [iam-proxy]] [--force] [--dry-run] [--no-pull]
#   status    for each component: current, changed (code or settings) or never deployed. Changes nothing.
#   up        pull master (--ff-only), then deploy every component that needs it, in the order server, agents, gateway.
#             Stops at the first failure and records nothing for the failed component.
#             If the stopped server hosts origin on loopback, a failed pull allows recovery from the local checkout.
#   --force   deploy the named components (all by default) even when nothing changed.
#   --dry-run say what would be deployed and why, and deploy nothing (no pull either).
#   --no-pull do not pull before deploying.
#
# Components:
#   server    `run-platform.sh down` then `up` (builds the release binary, starts the host process).
#   agents    scripts/run-agent-controller-k8s.sh up (builds and loads the controller and worker images, applies config, rolls out).
#   iam-proxy `scripts/run-iam-proxy-k8s.sh up` (oauth2-proxy + web layer; needs the public port free).
#
# A component is current when the signature recorded after its last success equals the one computed now. The signature is two hashes:
#   code      git index entries, the diff against HEAD and untracked files, over the paths the component is built from. Docs, specs,
#             the web app and tasks are not inputs, so changing only them rebuilds nothing. Any change under apps/ or crates/ rebuilds all
#             three components: the images share one cargo workspace.
#   settings  the environment the component is deployed with (APP_*, AGENT_*, MODEL_GATEWAY_*, KUBE_*), hashed, never stored.
# The server is also started when its pid file names no live process.
#
# Settings come from a file of your own, sourced if found ($REDEPLOY_CONF, else redeploy.conf in $APP_RUNTIME_DIR, in the parent of the checkout or in the checkout; the directory of the file is the runtime directory when APP_RUNTIME_DIR is unset; see
# scripts/redeploy.conf.example). It may define redeploy_env(), called with the component name before that component is hashed and
# deployed, to export what the deploy scripts need. Read it as the place where your restart scripts' `export` lines go.
#
# Output: each line is `[HH:MM:SS] component: step`, to the console and to $APP_RUNTIME_DIR/redeploy.log. The output of each step goes to
# its own file in $APP_RUNTIME_DIR/redeploy-logs/, and a long step prints a line every REDEPLOY_HEARTBEAT seconds (default 15) with
# the last line it wrote. A failure prints the end of that file. The run ends with a summary.
set -eu

ROOT_DIR=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT_DIR"

# The settings file: $REDEPLOY_CONF, then redeploy.conf in $APP_RUNTIME_DIR, in the parent of the checkout, in the checkout.
CONF=""
if [ -n "${REDEPLOY_CONF:-}" ]; then
    [ -f "$REDEPLOY_CONF" ] || {
        echo "REDEPLOY_CONF names no file: $REDEPLOY_CONF" >&2
        exit 2
    }
    CONF=$REDEPLOY_CONF
else
    for candidate in "${APP_RUNTIME_DIR:+$APP_RUNTIME_DIR/redeploy.conf}" "$ROOT_DIR/../redeploy.conf" "$ROOT_DIR/redeploy.conf"; do
        if [ -n "$candidate" ] && [ -f "$candidate" ]; then
            CONF=$candidate
            break
        fi
    done
fi
if [ -n "$CONF" ]; then
    CONF=$(CDPATH= cd -- "$(dirname "$CONF")" && pwd)/$(basename "$CONF")
fi

# The runtime directory holds the state, the logs and server.pid: $APP_RUNTIME_DIR, else the directory of the settings file.
RUNTIME_DIR=${APP_RUNTIME_DIR:-}
if [ -z "$RUNTIME_DIR" ] && [ -n "$CONF" ]; then
    RUNTIME_DIR=$(dirname "$CONF")
    export APP_RUNTIME_DIR=$RUNTIME_DIR
fi
RUNTIME_DIR=${RUNTIME_DIR:-$ROOT_DIR}
STATE_DIR=${REDEPLOY_STATE_DIR:-$RUNTIME_DIR/redeploy-state}
LOG_DIR=${REDEPLOY_LOG_DIR:-$RUNTIME_DIR/redeploy-logs}
RUN_LOG=${REDEPLOY_RUN_LOG:-$RUNTIME_DIR/redeploy.log}
BRANCH=${REDEPLOY_BRANCH:-master}
HEARTBEAT=${REDEPLOY_HEARTBEAT:-15}

redeploy_env() { :; }
if [ -n "$CONF" ]; then
    # shellcheck disable=SC1090
    . "$CONF"
else
    echo "no settings file found (looked in \$REDEPLOY_CONF, \$APP_RUNTIME_DIR, $ROOT_DIR/.. and $ROOT_DIR): the deploy scripts get the environment as it is" >&2
fi

COMMON="apps crates Cargo.toml Cargo.lock .cargo vendor Dockerfile"

paths_for() {
    case "$1" in
        server) echo "$COMMON demo db scripts/with-model-gateway.sh run-platform.sh docker-compose.demo.yml" ;;
        agents) echo "$COMMON k8s/dev-stack/agent-controller.yaml scripts/run-agent-controller-k8s.sh" ;;
        gateway) echo "$COMMON db k8s/dev-stack/model-gateway.yaml scripts/run-model-gateway-k8s.sh scripts/migrate.sh" ;;
        iam-proxy) echo "iam-proxy k8s/dev-stack/iam-proxy.yaml scripts/run-iam-proxy-k8s.sh" ;;
    esac
}

say() {
    line="[$(date +%H:%M:%S)] $*"
    printf '%s\n' "$line"
    printf '%s\n' "$line" >>"$RUN_LOG"
}

die() {
    say "error: $*" >&2
    exit 2
}

inputs_hash() {
    paths=$(paths_for "$1")
    {
        # shellcheck disable=SC2086
        git ls-files -s -- $paths
        # shellcheck disable=SC2086
        git diff HEAD -- $paths
        # shellcheck disable=SC2086
        git ls-files -o --exclude-standard -- $paths | while IFS= read -r file; do
            printf '%s ' "$file"
            sha256sum <"$file"
        done
    } | sha256sum | cut -d' ' -f1
}

settings_hash() {
    (
        redeploy_env "$1" >/dev/null 2>&1 || exit 0
        env | grep -E '^(APP_|AGENT_|MODEL_GATEWAY_|KUBE_|IAM_)' | grep -v '^APP_BUILD_' | sort | sha256sum | cut -d' ' -f1
    ) || echo unavailable
}

recorded() { cat "$STATE_DIR/$1" 2>/dev/null || true; }

# The server writes its pid file into the runtime directory the settings give it, which may differ from ours.
server_alive() {
    server_dir=$(
        redeploy_env server >/dev/null 2>&1 || true
        printf '%s' "${APP_RUNTIME_DIR:-$RUNTIME_DIR}"
    )
    [ -f "$server_dir/server.pid" ] && kill -0 "$(cat "$server_dir/server.pid")" 2>/dev/null
}

# The development server can host its own Git remote. A failed pull must
# not prevent the same invocation from bringing that server back.
can_recover_from_local_checkout() {
    case " $* " in
        *" server "*) ;;
        *) return 1 ;;
    esac
    if server_alive; then
        return 1
    fi
    case "$(git remote get-url origin)" in
        ssh://*@127.0.0.1:*/*|ssh://*@localhost:*/*|ssh://*@\[::1\]:*/*)
            git rev-parse --verify HEAD >/dev/null 2>&1 ;;
        *) return 1 ;;
    esac
}

# The signature of a component now: the hash of its code and the hash of its settings.
signature_of() {
    printf '%s %s' "$(inputs_hash "$1")" "$(settings_hash "$1")"
}

# reason_for COMPONENT SIGNATURE: why the component needs a deploy, or nothing when it is current.
reason_for() {
    old=$(recorded "$1")
    if [ -z "$old" ]; then
        echo "never deployed"
    elif [ "${old%% *}" != "${2%% *}" ]; then
        echo "code changed"
    elif [ "${old#* }" != "${2#* }" ]; then
        echo "settings changed"
    elif [ "$1" = server ] && ! server_alive; then
        echo "server is not running"
    fi
}

# run_step COMPONENT LABEL COMMAND...: runs the command with the component's settings, output to its own file, a heartbeat on the console.
run_step() {
    step_component=$1
    label=$2
    shift 2
    raw="$LOG_DIR/$step_component-$(date +%Y%m%d-%H%M%S).log"
    say "$step_component: $label"
    step_started=$(date +%s)
    (
        redeploy_env "$step_component"
        "$@"
    ) >"$raw" 2>&1 &
    pid=$!
    waited=0
    while kill -0 "$pid" 2>/dev/null; do
        sleep 1
        waited=$((waited + 1))
        if [ $((waited % HEARTBEAT)) -eq 0 ]; then
            say "$step_component: $label ... ${waited}s, last: $(tail -n 1 "$raw" | cut -c1-110)"
        fi
    done
    status=0
    wait "$pid" || status=$?
    took=$(($(date +%s) - step_started))
    if [ "$status" -ne 0 ]; then
        say "$step_component: $label FAILED (exit $status) after ${took}s; full output: $raw"
        tail -n 15 "$raw" | sed 's/^/    | /'
        return 1
    fi
    say "$step_component: $label done in ${took}s"
}

deploy() {
    case "$1" in
        server)
            run_step server "stop" sh ./run-platform.sh down || return 1
            run_step server "build and start" sh ./run-platform.sh up || return 1
            # `up` also succeeds when an older server answers on the port while the new one died; the pid file tells.
            if ! server_alive; then
                say "server: FAILED: no live process in the pid file after the start (does another server hold the port? see server.log in the runtime directory)"
                return 1
            fi
            ;;
        agents) run_step agents "build, load, roll out controller and worker" sh scripts/run-agent-controller-k8s.sh up ;;
        gateway) run_step gateway "build, load, roll out" sh scripts/run-model-gateway-k8s.sh up ;;
        iam-proxy) run_step iam-proxy "render configs, apply manifests, roll out" sh scripts/run-iam-proxy-k8s.sh up ;;
    esac
}

cmd_status() {
    for component in "$@"; do
        reason=$(reason_for "$component" "$(signature_of "$component")")
        printf '%-8s %s\n' "$component" "${reason:-current}"
    done
}

cmd_up() {
    mkdir -p "$STATE_DIR" "$LOG_DIR"
    if ! mkdir "$STATE_DIR/lock" 2>/dev/null; then
        die "another redeploy is running (remove $STATE_DIR/lock if it is not)"
    fi
    trap 'rmdir "$STATE_DIR/lock" 2>/dev/null || true' EXIT
    say "redeploy started: $*"

    if [ "$DRY_RUN" -eq 0 ] && [ "$PULL" -eq 1 ]; then
        say "git: pull origin $BRANCH (ff-only)"
        if ! git pull --ff-only origin "$BRANCH" >>"$RUN_LOG" 2>&1; then
            can_recover_from_local_checkout "$@" || die "git pull failed; see $RUN_LOG"
            say "git: local origin unavailable with server stopped; deploying checkout $(git rev-parse --short HEAD)"
        fi
    fi

    summary=""
    failed=0
    for component in "$@"; do
        if [ "$failed" -eq 1 ]; then
            summary="$summary$(printf '%-8s %s' "$component" "not run (an earlier component failed)")
"
            continue
        fi
        signature=$(signature_of "$component")
        reason=$(reason_for "$component" "$signature")
        if [ -z "$reason" ] && [ "$FORCE" -eq 1 ]; then
            reason="forced"
        fi
        if [ -z "$reason" ]; then
            say "$component: current, skipped"
            summary="$summary$(printf '%-8s %s' "$component" "skipped (current)")
"
            continue
        fi
        if [ "$DRY_RUN" -eq 1 ]; then
            say "$component: would deploy ($reason)"
            summary="$summary$(printf '%-8s %s' "$component" "would deploy ($reason)")
"
            continue
        fi
        say "$component: deploying ($reason)"
        component_started=$(date +%s)
        if deploy "$component"; then
            printf '%s\n' "$signature" >"$STATE_DIR/$component"
            summary="$summary$(printf '%-8s %s' "$component" "deployed ($reason), $(($(date +%s) - component_started))s")
"
        else
            failed=1
            summary="$summary$(printf '%-8s %s' "$component" "FAILED")
"
        fi
    done

    say "summary:"
    printf '%s' "$summary" | sed 's/^/    /' | tee -a "$RUN_LOG"
    [ "$failed" -eq 0 ]
}

MODE=up
FORCE=0
DRY_RUN=0
PULL=1
COMPONENTS=""
for arg in "$@"; do
    case "$arg" in
        status | up) MODE=$arg ;;
        server | agents | gateway | iam-proxy) COMPONENTS="$COMPONENTS $arg" ;;
        --force) FORCE=1 ;;
        --dry-run) DRY_RUN=1 ;;
        --no-pull) PULL=0 ;;
        -h | --help) sed -n '2,/^set -eu/p' "$0" | sed '$d'; exit 0 ;;
        *) echo "unknown argument: $arg (see $0 --help)" >&2; exit 2 ;;
    esac
done
[ -n "$COMPONENTS" ] || COMPONENTS="server agents gateway iam-proxy"
mkdir -p "$RUNTIME_DIR"

case "$MODE" in
    status) cmd_status $COMPONENTS ;;
    up) cmd_up $COMPONENTS ;;
esac
