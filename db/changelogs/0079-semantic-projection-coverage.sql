--liquibase formatted sql

-- OpenSpec task 3.2: durable freshness identity for every semantic corpus.
-- The embedding tables keep the searchable payload; this table keeps the
-- explicit coverage contract used by startup backfill. `entity_key` is a
-- stable key within a projection (path, commit SHA, MR UUID, requirement
-- UUID, architecture-element UUID, or decision UUID).
--changeset ai-author:0079-semantic-projection-coverage
CREATE TABLE semantic_projection_coverage (
    projection TEXT NOT NULL,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    entity_key TEXT NOT NULL,
    source_sha TEXT,
    source_blob_oid TEXT,
    model_id TEXT NOT NULL,
    schema_version TEXT NOT NULL,
    covered_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (projection, repo_id, entity_key, model_id)
);

CREATE INDEX semantic_projection_coverage_repo_idx
    ON semantic_projection_coverage (repo_id, projection, model_id);

--rollback DROP INDEX semantic_projection_coverage_repo_idx;
--rollback DROP TABLE semantic_projection_coverage;
