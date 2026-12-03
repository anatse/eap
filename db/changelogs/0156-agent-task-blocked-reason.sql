--liquibase formatted sql

--changeset ai-author:0156-agent-task-blocked-reason
-- agent-coding-iteration (REQ-ACI-017, ACI27): why a task is `blocked`. Only `dependencies` may be
-- lifted by closing or removing a dependency; a task stopped for clarification or because it is too
-- large for one attempt waits for a person, otherwise it would re-enter dispatch with the same text.
ALTER TABLE agent_task ADD COLUMN blocked_reason TEXT
    CHECK (blocked_reason IN ('dependencies', 'clarification', 'decomposition'));

-- Existing rows: a blocked task with an unfinished blocker was blocked by the dependency graph
-- (`add_dependency` blocks only such rows); any other blocked row came from `block`, i.e. a
-- clarification request.
UPDATE agent_task t SET blocked_reason = CASE
        WHEN EXISTS (SELECT 1 FROM agent_task_dependency d JOIN agent_task b ON b.id = d.blocking_task_id
                     WHERE d.blocked_task_id = t.id AND b.status <> 'done') THEN 'dependencies'
        ELSE 'clarification'
    END
WHERE t.status = 'blocked';

ALTER TABLE agent_task ADD CONSTRAINT agent_task_blocked_reason_matches_status
    CHECK ((status = 'blocked') = (blocked_reason IS NOT NULL));

--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_blocked_reason_matches_status;
--rollback ALTER TABLE agent_task DROP COLUMN blocked_reason;
