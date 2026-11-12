--liquibase formatted sql

--changeset ai-author:0229-agent-task-evidence-binding
-- scenario-evidence-contract 1.2 (REQ-SEC-001): what an adopted task proves. `evidence_binding` holds the scenarios the
-- task is bound to and the `.platform/tasks.yaml` task that runs each check, or the reasons a binding could not be
-- resolved; NULL for a task adopted before the binding existed and for a task with nothing to bind.
-- `evidence_unresolved` is the reason of a task adoption blocked because a named scenario or a check context does not
-- resolve; a repeated adoption re-resolves it.
ALTER TABLE agent_task ADD COLUMN evidence_binding JSONB NULL;

ALTER TABLE agent_task DROP CONSTRAINT agent_task_blocked_reason_check;
ALTER TABLE agent_task ADD CONSTRAINT agent_task_blocked_reason_check
    CHECK (blocked_reason IN ('dependencies', 'clarification', 'decomposition', 'evidence_unresolved'));

--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_blocked_reason_check;
--rollback UPDATE agent_task SET status = 'open', blocked_reason = NULL WHERE blocked_reason = 'evidence_unresolved';
--rollback ALTER TABLE agent_task ADD CONSTRAINT agent_task_blocked_reason_check CHECK (blocked_reason IN ('dependencies', 'clarification', 'decomposition'));
--rollback ALTER TABLE agent_task DROP COLUMN evidence_binding;
