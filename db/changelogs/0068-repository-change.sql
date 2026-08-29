--liquibase formatted sql

-- Phase 9, task 9b-2 (`tasks/phase-9-specification-traceability.md`):
-- one execution row per (spec_change, repository) scope entry. The
-- spec_change projection is rebuilt from Git, but this table deliberately
-- keeps the agent/human execution state separate so a reimport cannot reset
-- it (D19).

--changeset ai-author:0068-repository-change
CREATE TABLE repository_change (
    id UUID PRIMARY KEY,
    spec_change_id UUID NOT NULL REFERENCES spec_change (id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository (id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'PLANNED'
        CHECK (status IN ('PLANNED', 'READY', 'IN_PROGRESS', 'COMPLETED', 'VERIFIED', 'MERGED')),
    UNIQUE (spec_change_id, repo_id)
);
CREATE INDEX repository_change_repo_id_idx ON repository_change (repo_id);

--rollback DROP INDEX repository_change_repo_id_idx;
--rollback DROP TABLE repository_change;
