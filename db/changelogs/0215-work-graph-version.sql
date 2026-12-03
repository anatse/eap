--liquibase formatted sql

--changeset ai-author:0215-work-graph-version
-- engineering-change REQ-ENC-003 and REQ-ENC-004 (decision D3, variant A). A change has a graph of packages, and the graph has a
-- version: the first adoption is version 1, and a later change of a line after adoption is a new version (task 2.2). Only the versions
-- after the first are rows here: version 1 is implicit and is read from Git by the change's own `created_from_sha`, so a change that
-- was adopted before this migration needs no row and no rewrite. The row holds no snapshot of the definitions; they are read from Git
-- by `source_sha`.
CREATE TABLE work_graph_version (
    spec_change_id UUID NOT NULL REFERENCES spec_change(id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK (version >= 1),
    source_sha TEXT NOT NULL,
    reason TEXT NOT NULL CHECK (reason <> ''),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (spec_change_id, version)
);

-- The graph version a task was created from. NULL on every task that exists now: it reads as version 1, so no existing row changes.
ALTER TABLE agent_task ADD COLUMN graph_version INTEGER NULL CHECK (graph_version >= 1);

--rollback ALTER TABLE agent_task DROP COLUMN graph_version;
--rollback DROP TABLE work_graph_version;
