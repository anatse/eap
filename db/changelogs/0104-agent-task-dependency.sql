--liquibase formatted sql

-- `agent-task-orchestration` task 1.1 (REQ-AEP-004). This deliberately
-- reverses `0062-agent-task.sql`'s own explicit decision -- "no
-- dependency graph, no automatic decomposition" -- and the proposal
-- names that reversal out loud rather than extending the table quietly:
-- item 8 of the user's own findings asks for exactly what 0062 declined.
--
-- Edges are (blocked, blocking) pairs between two `agent_task` rows and
-- may cross repositories from the start (design.md, Развилка 3):
-- `list_change_tasks` already reads cross-repo adopted tasks grouped by
-- repository, so the graph lands on a grouping that exists rather than
-- inventing a second one. Constraining the first pass to one repository
-- would later mean *changing* the shape, not widening it.

--changeset ai-author:0104-agent-task-dependency
CREATE TABLE agent_task_dependency (
    blocked_task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    blocking_task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by TEXT NOT NULL,
    PRIMARY KEY (blocked_task_id, blocking_task_id),
    -- A task blocking itself is the degenerate cycle: it could never be
    -- claimed. Cycles of length > 1 can't be expressed as a row
    -- constraint and are refused at insert time by
    -- `AgentTaskDependencyRepository::add` instead.
    CONSTRAINT agent_task_dependency_no_self_chk CHECK (blocked_task_id <> blocking_task_id)
);

-- The primary key already serves "what blocks this task"; the reverse
-- direction -- "what does closing this task unblock" -- is what task 1.2
-- walks on every completion, so it gets its own index.
CREATE INDEX agent_task_dependency_blocking_idx ON agent_task_dependency (blocking_task_id);

-- A fifth status. `blocked` is a real state, not a derived view over the
-- edge table: task 1.2's unblocking transition publishes
-- `task_status_changed` (REQ-TWH-002) on `blocked -> open`, and an event
-- needs a stored state to have transitioned *from*. Claimability is
-- still enforced by `claim`'s own CAS rather than by this column alone,
-- so a stale `open` row with live blockers is refused, not claimed.
ALTER TABLE agent_task DROP CONSTRAINT agent_task_status_check;
ALTER TABLE agent_task ADD CONSTRAINT agent_task_status_check
    CHECK (status IN ('open', 'in_progress', 'done', 'cancelled', 'blocked'));

--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_status_check;
--rollback ALTER TABLE agent_task ADD CONSTRAINT agent_task_status_check CHECK (status IN ('open', 'in_progress', 'done', 'cancelled'));
--rollback DROP INDEX agent_task_dependency_blocking_idx;
--rollback DROP TABLE agent_task_dependency;
