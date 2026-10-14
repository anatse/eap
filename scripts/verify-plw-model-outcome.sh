#!/bin/sh
# PLW 4.47 (REQ-PLW-017): the typed outcome of a model request, from the worker's mapping to the stored receipt.
set -eu
cargo test --locked -p agent-controller -- a_model_receipt_carries_the_outcome_the_provider_or_the_network_earned
cargo test --locked -p metadata -- deployment_usage_is_scoped_idempotent_and_preserves_unknown_usage a_model_receipt_without_a_durable_admission_is_rejected an_advisor_deployment_pinned_on_the_run_is_admitted_and_its_receipt_accepted
cargo test --locked -p server -- managed_model_request_admission_is_durable_and_idempotent deployment_usage_rest_is_authenticated_idempotent_and_run_scoped admit_and_receipt_refuse_a_deployment_the_run_is_not_pinned_to
echo PLW_MODEL_OUTCOME_GREEN_CONFIRMED
