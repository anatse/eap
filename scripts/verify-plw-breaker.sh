#!/bin/sh
# PLW 4.48 (REQ-PLW-017, D17): the shared circuit breaker of a model deployment, from its setting to the probe that closes it.
# No test here stores a model secret: the validation Job has Postgres but no Vault.
set -eu
# The catalog tests empty the catalog tables of the shared test database, which would wipe the data of tests running beside them:
# they run alone, first.
cargo test --locked -p metadata -- a_deployments_circuit_breaker_is_two_bounded_whole_numbers_and_round_trips
cargo test --locked -p metadata -- transient_failures_in_a_row_open_the_breaker_and_pause_the_deployment a_late_receipt_cannot_move_a_breaker_that_has_moved_on an_open_breaker_refuses_until_its_cooldown_ends_and_then_lets_exactly_one_probe_through the_probe_answer_closes_or_reopens_the_breaker_and_nothing_else_does a_lost_probe_is_fenced_by_its_permit_and_an_answerless_probe_gives_the_permit_back
cargo test --locked -p agent-controller -- an_open_breaker_is_a_resumable_wait_with_its_own_source a_probe_request_that_never_ends_is_cut_off_at_the_deadline_of_its_permit
cargo test --locked -p server -- admission_refuses_with_its_own_code_while_the_breaker_of_the_deployment_is_open a_probe_the_budget_refuses_gives_its_permit_back an_open_breaker_refusal_does_not_spend_provider_attempt_limit lifting_the_pause_by_hand_closes_the_breaker_and_ends_its_series
echo PLW_BREAKER_GREEN_CONFIRMED
