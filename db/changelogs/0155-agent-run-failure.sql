--liquibase formatted sql

--changeset ai-author:0155-agent-run-failure
-- agent-coding-iteration (REQ-ACI-002, REQ-ACI-011): the typed reason a coding attempt failed --
-- one class from a fixed list plus small structured data -- kept beside the run so the next
-- attempt of the chain can be given it as a section of its Context Pack. It is deliberately not a
-- free-text column: the class decides what the next attempt is told (REQ-ACI-011).
CREATE TABLE agent_run_failure (
    run_id      UUID PRIMARY KEY REFERENCES agent_run(id) ON DELETE CASCADE,
    class       TEXT NOT NULL CHECK (class IN ('no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large')),
    data        JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(data) = 'object' AND octet_length(data::text) <= 16384),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE agent_run_failure;
