--liquibase formatted sql

-- OpenSpec task 3.2: durable freshness identity for every semantic corpus.
-- The embedding tables keep the searchable payload; this table keeps the
-- explicit coverage contract used by startup backfill. `entity_key` is a
-- stable key within a projection (path, commit SHA, MR UUID, requirement
-- UUID, architecture-element UUID, or decision UUID).
--
-- Renumbered from 0079 to 0097 (real bug, found live): this file was
-- authored under a sequence number ("0079") already claimed by
-- 0079-agent-run.sql, and was never added to changelog-master.xml as a
-- result -- Liquibase never ran it on any environment, ever, even though
-- apps/server's own semantic-spec/architecture indexers have unconditionally
-- queried this table since the code referencing it shipped. Every run of
-- those indexers has been dead-lettering with "relation
-- \"semantic_projection_coverage\" does not exist" this whole time; nobody
-- noticed because the dead-letter queue swallows the failure per-repo
-- rather than surfacing it anywhere visible.
--changeset ai-author:0097-semantic-projection-coverage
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
