--liquibase formatted sql

--changeset ai-author:0168-diagnostic-model-request-admission
CREATE TABLE deployment_diagnostic_usage_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deployment_catalog_entity_id UUID NOT NULL REFERENCES catalog_entity(id),
    operation_id UUID NOT NULL,
    request_key TEXT NOT NULL CHECK (length(request_key) BETWEEN 1 AND 200),
    origin TEXT NOT NULL CHECK (length(origin) BETWEEN 1 AND 80),
    request_state TEXT NOT NULL CHECK (request_state IN ('reserved', 'known', 'unknown')),
    reserved_tokens BIGINT NOT NULL CHECK (reserved_tokens >= 0),
    input_tokens BIGINT CHECK (input_tokens >= 0),
    output_tokens BIGINT CHECK (output_tokens >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    server_recorded_at TIMESTAMPTZ,
    CONSTRAINT deployment_diagnostic_known_complete CHECK (
        request_state <> 'known' OR (input_tokens IS NOT NULL AND output_tokens IS NOT NULL)
    ),
    CONSTRAINT deployment_diagnostic_reserved_pending CHECK (
        request_state <> 'reserved' OR (input_tokens IS NULL AND output_tokens IS NULL AND server_recorded_at IS NULL)
    ),
    CONSTRAINT deployment_diagnostic_request_key UNIQUE (deployment_catalog_entity_id, request_key)
);

CREATE INDEX deployment_diagnostic_usage_window_idx
    ON deployment_diagnostic_usage_event (deployment_catalog_entity_id, server_recorded_at);

--rollback DROP TABLE deployment_diagnostic_usage_event;
