--liquibase formatted sql

-- Product-process launches are durable snapshots owned by one repository change.
-- Reimports replace only the current definition projection, never these rows.

--changeset ai-author:0177-product-process-execution
CREATE UNIQUE INDEX repository_change_repo_id_id_key ON repository_change (repo_id, id);

CREATE TABLE product_process_execution (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository (id) ON DELETE CASCADE,
    repository_change_id UUID NOT NULL,
    process_slug TEXT NOT NULL,
    definition_sha TEXT NOT NULL,
    content_sha TEXT NOT NULL,
    schema_version INT NOT NULL CHECK (schema_version > 0),
    definition JSONB NOT NULL CHECK (jsonb_typeof(definition) = 'object'),
    current_stage_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status = 'active'),
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    idempotency_key TEXT NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    started_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (repo_id, repository_change_id) REFERENCES repository_change (repo_id, id) ON DELETE CASCADE,
    UNIQUE (repository_change_id, idempotency_key)
);

CREATE INDEX product_process_execution_change_created_idx ON product_process_execution (repository_change_id, created_at, id);

--rollback DROP INDEX product_process_execution_change_created_idx;
--rollback DROP TABLE product_process_execution;
--rollback DROP INDEX repository_change_repo_id_id_key;
