#!/bin/sh
set -eu
cargo test --locked -p metadata --lib validation_execution::tests::validation_job_name_is_deterministic_for_an_execution
cargo test --locked -p metadata --lib
cargo check --locked -p agentgw
