#!/bin/sh
# The build hook `demo/jenkins/Jenkinsfile.example`'s own reference
# pipeline already looks for at the repo root ("if [ -f build.sh ]")
# (P2-11, ARCHITECTURE.md §4.2a) -- this is what makes the existing,
# unmodified Jenkins integration report a real pass/fail for *this*
# project's own PRs, with zero Jenkinsfile changes needed: the pipeline
# doesn't know or care what a "build" means, it just runs this script
# and reports its real exit code.
#
# Bootstraps a Rust toolchain via rustup if `cargo` isn't already on
# PATH -- a from-scratch CI agent (this project's own demo Jenkins image
# included) has no reason to carry one pre-installed. Installed under
# $HOME/.cargo, which on the demo Jenkins agent is the `demo_jenkins_data`
# volume (`demo/docker-compose.yml`) -- persists across job runs on that
# same agent, so only the *first* real build pays the install cost, not
# every one.
set -eu

if ! command -v cargo >/dev/null 2>&1; then
  echo "build.sh: cargo not found -- installing a Rust toolchain via rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable --profile minimal
fi
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"

# Idempotent (a no-op, fast, if already present) -- always checked, not
# just on a fresh install. Found live, the hard way: `--profile minimal`
# alone gives rustc/cargo but not clippy, and a from-scratch Jenkins
# agent's own first real run installed exactly that (before this fix
# existed) -- `make lint` then failed on "'cargo-clippy' is not
# installed for the toolchain," not on anything this project's own code
# got wrong. Re-running this after that partial install must still add
# the missing component rather than silently skipping because `cargo`
# itself was already on PATH.
rustup component add clippy rustfmt

# Runs `make pr`'s own four steps one at a time -- not `exec make pr` as
# one opaque call -- so `xtask build-report` can write a real
# `build-summary.txt` regardless of outcome: which steps ran, real
# pass/fail/skip, real duration. Asked directly, live: a *passing*
# build's own check-run summary was just the canned "build.sh passed,"
# not "what was actually verified." `check`/`web-build` have no
# structured diagnostic writer of their own (unlike `lint`/`web-lint`,
# see `xtask clippy-report`/`weblint-report`), so their own output is
# captured to `build-step-<name>.log` for `build-report` to tail on
# failure.
rm -f build-step-*.log build-summary.txt build-annotations.json

overall_status=0
skip_rest=0
step_args=""

for step in check lint web-lint web-build; do
  if [ "$skip_rest" = "1" ]; then
    step_args="$step_args --step ${step}:skip:0"
    continue
  fi

  start=$(date +%s)
  if make "$step" >"build-step-${step}.log" 2>&1; then
    status=pass
  else
    status=fail
    overall_status=1
    skip_rest=1
  fi
  end=$(date +%s)
  step_args="$step_args --step ${step}:${status}:$((end - start))"

  # A passing step's own log is just build noise -- only a failing
  # step's is worth `build-report` reading back.
  if [ "$status" = "pass" ]; then
    rm -f "build-step-${step}.log"
  else
    cat "build-step-${step}.log"
  fi
done

# shellcheck disable=SC2086
cargo run --release -p xtask -- build-report $step_args
rm -f build-step-*.log

exit "$overall_status"
