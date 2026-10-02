--liquibase formatted sql

--changeset ai-author:0170-managed-model-request-admission
ALTER TABLE deployment_token_usage_event
    ADD COLUMN request_state TEXT,
    ADD COLUMN reserved_tokens BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN estimated_input_tokens BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN max_output_tokens BIGINT;

UPDATE deployment_token_usage_event
SET request_state = CASE WHEN is_unknown THEN 'unknown' ELSE 'known' END;

ALTER TABLE deployment_token_usage_event
    ALTER COLUMN request_state SET NOT NULL,
    ADD CONSTRAINT deployment_token_usage_request_state
        CHECK (request_state IN ('reserved', 'known', 'unknown')),
    ADD CONSTRAINT deployment_token_usage_reservation_nonnegative
        CHECK (reserved_tokens >= 0),
    ADD CONSTRAINT deployment_token_usage_estimate_nonnegative
        CHECK (estimated_input_tokens >= 0),
    ADD CONSTRAINT deployment_token_usage_output_cap_positive
        CHECK (max_output_tokens IS NULL OR max_output_tokens > 0),
    ADD CONSTRAINT deployment_token_usage_state_payload
        CHECK (
            (request_state = 'reserved' AND is_unknown AND input_tokens IS NULL AND output_tokens IS NULL)
            OR (request_state = 'known' AND NOT is_unknown AND input_tokens IS NOT NULL AND output_tokens IS NOT NULL)
            OR (request_state = 'unknown' AND is_unknown)
        );

--rollback ALTER TABLE deployment_token_usage_event DROP CONSTRAINT deployment_token_usage_state_payload, DROP CONSTRAINT deployment_token_usage_output_cap_positive, DROP CONSTRAINT deployment_token_usage_estimate_nonnegative, DROP CONSTRAINT deployment_token_usage_reservation_nonnegative, DROP CONSTRAINT deployment_token_usage_request_state, DROP COLUMN max_output_tokens, DROP COLUMN estimated_input_tokens, DROP COLUMN reserved_tokens, DROP COLUMN request_state;
