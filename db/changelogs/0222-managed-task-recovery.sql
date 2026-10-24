--liquibase formatted sql

-- managed-agent-operability 3.1 (REQ-MAR-002): a human recovery request is
-- durable before the controller touches the owned operation. Revision is the
-- human CAS; generation fences a requeued attempt from its predecessor.

--changeset ai-author:0222-managed-task-recovery
ALTER TABLE agent_task
    ADD COLUMN revision BIGINT NOT NULL DEFAULT 1 CHECK (revision > 0),
    ADD COLUMN attempt_generation BIGINT NOT NULL DEFAULT 1 CHECK (attempt_generation > 0);

CREATE FUNCTION agent_task_revision_bump() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW.revision := OLD.revision + 1;
    RETURN NEW;
END
$$;

CREATE TRIGGER agent_task_revision_trigger
    BEFORE UPDATE ON agent_task
    FOR EACH ROW EXECUTE FUNCTION agent_task_revision_bump();

CREATE TABLE managed_task_recovery (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE RESTRICT,
    operation_key TEXT NOT NULL,
    expected_revision BIGINT NOT NULL CHECK (expected_revision > 0),
    attempt_generation BIGINT NOT NULL CHECK (attempt_generation > 0),
    idempotency_key TEXT NOT NULL,
    requester TEXT NOT NULL,
    reason TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'requested'
        CHECK (status IN ('requested', 'stopping', 'unknown', 'confirmed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (task_id, idempotency_key)
);

CREATE UNIQUE INDEX managed_task_recovery_one_active_per_task
    ON managed_task_recovery (task_id)
    WHERE status <> 'confirmed';
CREATE INDEX managed_task_recovery_due_idx
    ON managed_task_recovery (status, updated_at, id);

ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check;
ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN (
    'created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled',
    'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked', 'diagnostic',
    'definition_changed', 'recovery_requested', 'recovery_confirmed'
));

--rollback DROP INDEX managed_task_recovery_due_idx;
--rollback DROP INDEX managed_task_recovery_one_active_per_task;
--rollback DROP TABLE managed_task_recovery;
--rollback ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check;
--rollback ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN ('created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled', 'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked', 'diagnostic')) NOT VALID;
--rollback DROP TRIGGER agent_task_revision_trigger ON agent_task;
--rollback DROP FUNCTION agent_task_revision_bump();
--rollback ALTER TABLE agent_task DROP COLUMN attempt_generation, DROP COLUMN revision;
