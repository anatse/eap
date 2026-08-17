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

exec make pr
