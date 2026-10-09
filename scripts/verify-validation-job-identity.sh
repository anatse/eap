#!/bin/sh
set -eu
cargo test --locked -p metadata validation_execution::tests::validation_job_name_is_deterministic_for_an_execution --lib
cargo test --locked -p metadata --lib validation_execution::tests::dispatcher_lease_rejects_progress_from_an_expired_owner -- --ignored
