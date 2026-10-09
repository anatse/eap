#!/bin/sh
set -eu
cargo test --locked -p metadata --lib validation_execution::tests::manifest_hash_is_stable_and_sensitive_to_task_changes
cargo test --locked -p metadata --lib validation_execution::tests::validation_input_rejects_invalid_sha_quota_and_manifest
cargo clippy --locked -p metadata --lib --tests -- -D warnings
echo VALIDATION_EXECUTION_RECORDS_UNIT_GREEN_CONFIRMED
