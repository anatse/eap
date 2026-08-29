--liquibase formatted sql

-- Phase 9, task 9c-2: an adopted queue item keeps both ends of the
-- traceability link.  Existing hand-created tasks remain ordinary queue
-- items with both columns NULL.

--changeset ai-author:0070-agent-task-spec-links
ALTER TABLE agent_task
    ADD COLUMN spec_change_task_id UUID REFERENCES spec_change_task(id) ON DELETE RESTRICT,
    ADD COLUMN repository_change_id UUID REFERENCES repository_change(id) ON DELETE RESTRICT,
    ADD CONSTRAINT agent_task_spec_links_pair_chk
        CHECK ((spec_change_task_id IS NULL) = (repository_change_id IS NULL));

CREATE UNIQUE INDEX agent_task_spec_change_task_repository_change_uq
    ON agent_task (spec_change_task_id, repository_change_id)
    WHERE spec_change_task_id IS NOT NULL AND repository_change_id IS NOT NULL;

CREATE INDEX agent_task_repository_change_id_idx ON agent_task (repository_change_id);

--rollback DROP INDEX agent_task_repository_change_id_idx;
--rollback DROP INDEX agent_task_spec_change_task_repository_change_uq;
--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_spec_links_pair_chk;
--rollback ALTER TABLE agent_task DROP COLUMN repository_change_id, DROP COLUMN spec_change_task_id;
