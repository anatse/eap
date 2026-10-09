#!/bin/sh
set -eu
cargo test --locked -p agentgw validation_job_name_is_deterministic_for_an_execution --lib
