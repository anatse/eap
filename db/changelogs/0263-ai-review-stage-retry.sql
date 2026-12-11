--liquibase formatted sql

--changeset ai-author:0263-ai-review-stage-retry
CREATE TABLE ai_review_stage_retry (
    run_id UUID NOT NULL,
    block_path INTEGER[] NOT NULL,
    idempotency_key TEXT NOT NULL CHECK (length(btrim(idempotency_key)) BETWEEN 1 AND 191),
    requested_by TEXT NOT NULL,
    requested_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, block_path, idempotency_key),
    FOREIGN KEY (run_id, block_path) REFERENCES ai_review_block_task(run_id, block_path) ON DELETE CASCADE
);

--rollback DROP TABLE ai_review_stage_retry;
