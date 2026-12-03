-- Agent work continuity 2.2: durable fencing for task ownership epochs.
-- A subject may legitimately own more than one historical run, so subject
-- equality alone cannot reject a late write from an older continuation.
--changeset ai-author:0112-agent-run-fence
CREATE TABLE agent_run_fence (
    run_id UUID PRIMARY KEY REFERENCES agent_run(id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    epoch BIGINT NOT NULL CHECK (epoch > 0),
    active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (task_id, epoch)
);

CREATE INDEX agent_run_fence_active_task_idx ON agent_run_fence (task_id) WHERE active;

--rollback DROP INDEX agent_run_fence_active_task_idx;
--rollback DROP TABLE agent_run_fence;
