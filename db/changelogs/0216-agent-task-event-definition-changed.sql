--liquibase formatted sql

--changeset ai-author:0216-agent-task-event-definition-changed
-- engineering-change REQ-ENC-004 (decision D3, outcome (ii)): when the line a task was adopted from is changed in Git after the
-- adoption, the task's history says so. Additive history vocabulary: existing string-based readers keep what they read.
ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check;
ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN (
    'created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled',
    'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked', 'diagnostic',
    'definition_changed'
));

-- On rollback the old writers keep their old vocabulary; NOT VALID keeps rows already written with the new kind.
--rollback ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check;
--rollback ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN ('created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled', 'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked', 'diagnostic')) NOT VALID;
