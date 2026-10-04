--liquibase formatted sql

--changeset ai-author:0176-product-process-projection
-- The current Git-authored product-process definition is a read projection.
-- Git retains every version; executions can pin source_sha and content_sha.
CREATE TABLE spec_process_definition (
    repo_id UUID NOT NULL REFERENCES spec_source (repo_id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    schema_version INT NOT NULL CHECK (schema_version > 0),
    source_sha TEXT NOT NULL,
    content_sha TEXT NOT NULL,
    document JSONB NOT NULL CHECK (jsonb_typeof(document) = 'object'),
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, slug)
);

--rollback DROP TABLE spec_process_definition;
