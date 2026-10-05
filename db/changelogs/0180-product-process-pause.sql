-- Product-process pause commands are durable and scoped to one execution.
-- A task can be explicitly associated with at most one execution; intents and
-- runs inherit that association through their existing task references.
--changeset ai-author:0180-product-process-pause
ALTER TABLE product_process_execution DROP CONSTRAINT product_process_execution_status_check;
ALTER TABLE product_process_execution ADD CONSTRAINT product_process_execution_status_check
    CHECK (status IN ('active', 'pausing', 'paused'));

ALTER TABLE agent_task ADD COLUMN product_process_execution_id UUID;
ALTER TABLE agent_task ADD CONSTRAINT agent_task_product_process_execution_fk
    FOREIGN KEY (product_process_execution_id) REFERENCES product_process_execution(id) ON DELETE SET NULL;
CREATE INDEX agent_task_product_process_execution_idx
    ON agent_task (product_process_execution_id, status) WHERE product_process_execution_id IS NOT NULL;

CREATE TABLE product_process_execution_command (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    execution_id UUID NOT NULL REFERENCES product_process_execution(id) ON DELETE CASCADE,
    idempotency_key TEXT NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    action TEXT NOT NULL CHECK (action IN ('pause', 'resume')),
    reason TEXT NOT NULL,
    expected_revision BIGINT NOT NULL CHECK (expected_revision >= 0),
    result_revision BIGINT NOT NULL CHECK (result_revision >= 0),
    result_status TEXT NOT NULL CHECK (result_status IN ('active', 'pausing', 'paused')),
    actor_subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (execution_id, idempotency_key)
);

CREATE TABLE product_process_execution_event (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    execution_id UUID NOT NULL REFERENCES product_process_execution(id) ON DELETE CASCADE,
    command_id UUID REFERENCES product_process_execution_command(id) ON DELETE SET NULL,
    event_type TEXT NOT NULL CHECK (event_type IN ('pause_requested', 'pause_confirmed', 'resumed')),
    from_status TEXT NOT NULL CHECK (from_status IN ('active', 'pausing', 'paused')),
    to_status TEXT NOT NULL CHECK (to_status IN ('active', 'pausing', 'paused')),
    reason TEXT NOT NULL,
    actor_subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX product_process_execution_event_history_idx
    ON product_process_execution_event (execution_id, id);

--rollback DROP TABLE product_process_execution_event;
--rollback DROP TABLE product_process_execution_command;
--rollback DROP INDEX agent_task_product_process_execution_idx;
--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_product_process_execution_fk;
--rollback ALTER TABLE agent_task DROP COLUMN product_process_execution_id;
--rollback ALTER TABLE product_process_execution DROP CONSTRAINT product_process_execution_status_check;
--rollback ALTER TABLE product_process_execution ADD CONSTRAINT product_process_execution_status_check CHECK (status = 'active');
