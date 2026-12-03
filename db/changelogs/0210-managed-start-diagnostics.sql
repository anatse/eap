--liquibase formatted sql

--changeset ai-author:0210-managed-start-diagnostics
-- REQ-MAR-001: additive history vocabulary. Existing string-based readers retain the facts.
ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check;
ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN (
    'created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled',
    'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked', 'diagnostic'
));

-- Keep diagnostic evidence on rollback; old writers still have their original vocabulary.
-- NOT VALID preserves existing new-kind rows while checking all subsequent writes.
--rollback ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check;
--rollback ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN ('created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled', 'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked')) NOT VALID;
