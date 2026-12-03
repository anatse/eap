--liquibase formatted sql

-- Discovery outputs are durable, typed records attached to one pinned execution.
-- Source references point to existing Git, conversation, and verification objects.

--changeset ai-author:0178-product-process-discovery-result
ALTER TABLE product_process_execution
    DROP CONSTRAINT product_process_execution_status_check,
    ADD CONSTRAINT product_process_execution_status_check
        CHECK (status IN ('active', 'discovery_rejected'));

CREATE TABLE product_process_discovery_result (
    id UUID PRIMARY KEY,
    execution_id UUID NOT NULL REFERENCES product_process_execution (id) ON DELETE CASCADE,
    stage_id TEXT NOT NULL,
    output TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('positive', 'negative', 'unknown')),
    summary TEXT NOT NULL CHECK (length(btrim(summary)) BETWEEN 1 AND 4000),
    reason TEXT,
    intent_sha TEXT NOT NULL CHECK (intent_sha ~ '^[0-9a-f]{40,64}$'),
    spec_sha TEXT NOT NULL CHECK (spec_sha ~ '^[0-9a-f]{40,64}$'),
    sources JSONB NOT NULL CHECK (jsonb_typeof(sources) = 'array' AND jsonb_array_length(sources) > 0),
    recorded_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (outcome <> 'negative' OR length(btrim(coalesce(reason, ''))) > 0)
);

CREATE INDEX product_process_discovery_result_execution_idx
    ON product_process_discovery_result (execution_id, created_at, id);

--rollback DROP INDEX product_process_discovery_result_execution_idx;
--rollback DROP TABLE product_process_discovery_result;
--rollback ALTER TABLE product_process_execution DROP CONSTRAINT product_process_execution_status_check;
--rollback ALTER TABLE product_process_execution ADD CONSTRAINT product_process_execution_status_check CHECK (status = 'active');
