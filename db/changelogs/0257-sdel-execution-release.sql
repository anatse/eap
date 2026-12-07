--liquibase formatted sql

-- SDEL L1 (REQ-SDEL-004/005/009): durable execution release, separate from
-- task lifecycle. Existing rows default to released so migration cannot
-- unblock or re-block historical work; adoption writes held explicitly.

--changeset ai-author:0257-sdel-execution-release
ALTER TABLE repository_change
    ADD COLUMN execution_release TEXT NOT NULL DEFAULT 'released'
        CHECK (execution_release IN ('held', 'released')),
    ADD COLUMN execution_release_at TIMESTAMPTZ,
    ADD COLUMN execution_release_by TEXT,
    ADD COLUMN execution_release_reason TEXT;

ALTER TABLE agent_task
    ADD COLUMN execution_release TEXT NOT NULL DEFAULT 'released'
        CHECK (execution_release IN ('held', 'released')),
    ADD COLUMN execution_release_at TIMESTAMPTZ,
    ADD COLUMN execution_release_by TEXT,
    ADD COLUMN execution_release_reason TEXT;

CREATE INDEX agent_task_execution_held_idx
    ON agent_task (repo_id) WHERE execution_release = 'held';
CREATE INDEX repository_change_execution_release_idx
    ON repository_change (execution_release) WHERE execution_release = 'held';

--rollback DROP INDEX repository_change_execution_release_idx;
--rollback DROP INDEX agent_task_execution_held_idx;
--rollback ALTER TABLE agent_task DROP COLUMN execution_release_reason, DROP COLUMN execution_release_by, DROP COLUMN execution_release_at, DROP COLUMN execution_release;
--rollback ALTER TABLE repository_change DROP COLUMN execution_release_reason, DROP COLUMN execution_release_by, DROP COLUMN execution_release_at, DROP COLUMN execution_release;
