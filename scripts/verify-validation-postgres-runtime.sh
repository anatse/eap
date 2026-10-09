#!/bin/sh
# Compile the real Job builder, then let the operator drive disposable live probes.
set -eu
cargo test --locked -p agentgw --lib validation_postgres
cargo test --locked -p agentgw --lib validation_service_profiles
cargo clippy --locked -p spec -p agentgw -p test-support --lib --tests -- -D warnings
echo VALIDATION_POSTGRES_UNIT_GREEN_CONFIRMED
