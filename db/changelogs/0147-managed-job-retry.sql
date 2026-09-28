--liquibase formatted sql

-- Agent Coding Iteration 3.2: durable, preallocated child identities for
-- bounded managed-run retries. Reserving the child UUID before creating the
-- Agent Run lets a restarted controller address the same child again.

--changeset ai-author:0147-managed-job-retry
CREATE TABLE managed_job_retry (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    intent_id UUID NOT NULL REFERENCES managed_job_intent(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    attempt INTEGER NOT NULL CHECK (attempt > 1),
    parent_run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE RESTRICT,
    child_run_id UUID NOT NULL UNIQUE,
    operation_key TEXT NOT NULL UNIQUE,
    profile_id TEXT NOT NULL,
    profile_version INTEGER NOT NULL CHECK (profile_version > 0),
    state TEXT NOT NULL DEFAULT 'reserved'
        CHECK (state IN ('reserved', 'run_created', 'job_created', 'blocked', 'exhausted')),
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (intent_id, attempt)
);

CREATE INDEX managed_job_retry_due_idx
    ON managed_job_retry (state, updated_at, id);

--rollback DROP INDEX managed_job_retry_due_idx;
--rollback DROP TABLE managed_job_retry;
