-- Agent work continuity 2.4: task-level budget survives run replacement.
--changeset ai-author:0113-agent-task-budget
CREATE TABLE agent_task_budget (
    task_id UUID PRIMARY KEY REFERENCES agent_task(id) ON DELETE CASCADE,
    action_limit BIGINT NOT NULL CHECK (action_limit > 0),
    consumed_actions BIGINT NOT NULL DEFAULT 0 CHECK (consumed_actions >= 0),
    unknown_usage_events BIGINT NOT NULL DEFAULT 0 CHECK (unknown_usage_events >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE agent_task_budget;
