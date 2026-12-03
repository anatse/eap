--liquibase formatted sql

--changeset ai-author:0213-model-gateway-usage-observation
-- model-gateway REQ-MGW-008: a run in `shadow` mode goes through the Model Gateway, but the worker still admits and reports on its own and the
-- ledger stays the worker's. The gateway writes what it saw in the stream here, not into the ledger, and compares it with the worker's report
-- when that arrives, so the disagreement between the two counts is a row to query, not a log line to find.
CREATE TABLE model_gateway_usage_observation (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    deployment_catalog_entity_id UUID NOT NULL,
    agent_run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    -- Absent when the caller sent no request key: such a call is observed and cannot be compared.
    request_key TEXT,
    gateway_outcome TEXT NOT NULL,
    observed_input_tokens BIGINT,
    observed_output_tokens BIGINT,
    worker_input_tokens BIGINT,
    worker_output_tokens BIGINT,
    comparison TEXT NOT NULL CHECK (comparison IN ('pending', 'match', 'mismatch', 'worker_not_reported', 'not_comparable')),
    observed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    compared_at TIMESTAMPTZ
);

CREATE UNIQUE INDEX model_gateway_usage_observation_request
    ON model_gateway_usage_observation (agent_run_id, request_key) WHERE request_key IS NOT NULL;
CREATE INDEX model_gateway_usage_observation_disagreement
    ON model_gateway_usage_observation (deployment_catalog_entity_id, observed_at) WHERE comparison IN ('mismatch', 'worker_not_reported');

--rollback DROP TABLE model_gateway_usage_observation;
