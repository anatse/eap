--liquibase formatted sql

-- mvp-ai-programming-path 4.4: a failed verification becomes one bounded,
-- evidence-carrying follow-up task.  The fingerprint is the idempotency
-- boundary: redelivery of one failure cannot create a task storm.
--changeset ai-author:0132-agent-rework-task
ALTER TABLE agent_task DROP CONSTRAINT agent_task_kind_chk;
ALTER TABLE agent_task ADD CONSTRAINT agent_task_kind_chk
    CHECK (task_kind IN ('manual', 'review_follow_up', 'rework'));

CREATE TABLE agent_rework_task (
    task_id UUID PRIMARY KEY REFERENCES agent_task(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL UNIQUE,
    source_kind TEXT NOT NULL CHECK (source_kind IN ('check', 'deployment', 'test')),
    source_ref TEXT NOT NULL,
    source_sha TEXT NOT NULL,
    context TEXT NOT NULL,
    evidence JSONB NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 1 CHECK (attempt > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX agent_rework_task_repo_idx ON agent_rework_task (repo_id, created_at DESC);

--rollback DROP INDEX agent_rework_task_repo_idx;
--rollback DROP TABLE agent_rework_task;
--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_kind_chk;
--rollback ALTER TABLE agent_task ADD CONSTRAINT agent_task_kind_chk CHECK (task_kind IN ('manual', 'review_follow_up'));
