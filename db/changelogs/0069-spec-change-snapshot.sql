--liquibase formatted sql

-- Phase 9, task 9b-3 (`tasks/phase-9-specification-traceability.md`):
-- immutable baseline for every repository participating in a system-level
-- change. One row per (spec_change, repository); the SPEC repository and
-- implementation repositories deliberately share the same shape (D16).
--
-- The primary key makes re-baselining impossible in this MVP. If that
-- becomes a real requirement later, add snapshot_seq rather than updating
-- an existing row; history must remain immutable.

--changeset ai-author:0069-spec-change-snapshot
CREATE TABLE spec_change_snapshot (
    spec_change_id UUID NOT NULL REFERENCES spec_change (id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository (id) ON DELETE CASCADE,
    base_sha TEXT NOT NULL,
    taken_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (spec_change_id, repo_id)
);
CREATE INDEX spec_change_snapshot_repo_id_idx ON spec_change_snapshot (repo_id);

--rollback DROP INDEX spec_change_snapshot_repo_id_idx;
--rollback DROP TABLE spec_change_snapshot;
