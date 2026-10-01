--liquibase formatted sql

--changeset ai-author:0162-deployment-token-usage-ledger
-- Per-request usage is the durable source for deployment budget accounting.
-- The run totals remain a separate observability summary and are not imported
-- into this table.
CREATE TABLE deployment_token_usage_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deployment_catalog_entity_id UUID NOT NULL REFERENCES catalog_entity(id),
    repo_id UUID NOT NULL REFERENCES repository(id),
    agent_run_id UUID NOT NULL REFERENCES agent_run(id),
    request_key TEXT NOT NULL CHECK (length(request_key) BETWEEN 1 AND 200),
    origin TEXT NOT NULL CHECK (length(origin) BETWEEN 1 AND 80),
    input_tokens BIGINT CHECK (input_tokens >= 0),
    output_tokens BIGINT CHECK (output_tokens >= 0),
    is_unknown BOOLEAN NOT NULL,
    server_recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT deployment_token_usage_known_complete CHECK (
        is_unknown OR (input_tokens IS NOT NULL AND output_tokens IS NOT NULL)
    ),
    CONSTRAINT deployment_token_usage_request_key UNIQUE (deployment_catalog_entity_id, request_key)
);

CREATE INDEX deployment_token_usage_window_idx
    ON deployment_token_usage_event (deployment_catalog_entity_id, server_recorded_at);

--rollback DROP TABLE deployment_token_usage_event;
