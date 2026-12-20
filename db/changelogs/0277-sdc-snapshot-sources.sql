--liquibase formatted sql
-- SDC 4.1: pin architecture/deployment inputs with the participant snapshot.
--changeset ai-author:0277-sdc-snapshot-sources splitStatements:true
ALTER TABLE spec_change_snapshot ADD COLUMN sources_pinned BOOLEAN NOT NULL DEFAULT FALSE;
CREATE TABLE spec_change_snapshot_source (
    spec_change_id UUID NOT NULL,
    declaring_repo_id UUID NOT NULL,
    source_repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    source_ref TEXT NOT NULL,
    source_sha TEXT NOT NULL,
    PRIMARY KEY (spec_change_id, declaring_repo_id, source_repo_id, source_ref),
    FOREIGN KEY (spec_change_id, declaring_repo_id) REFERENCES spec_change_snapshot(spec_change_id, repo_id) ON DELETE CASCADE
);
CREATE INDEX spec_change_snapshot_source_lookup_idx
    ON spec_change_snapshot_source(spec_change_id, declaring_repo_id);
--rollback DROP INDEX spec_change_snapshot_source_lookup_idx;
--rollback DROP TABLE spec_change_snapshot_source;
