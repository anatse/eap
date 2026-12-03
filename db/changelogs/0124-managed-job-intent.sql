--liquibase formatted sql

-- Managed-agent execution 2.2: platform-owned Job intent shared by all
-- controller replicas. The operation key is the reconciliation boundary
-- with Kubernetes; the row survives controller restarts and records the
-- Agent Run identity before the first Kubernetes side effect.

--changeset ai-author:0124-managed-job-intent
CREATE TABLE managed_job_intent (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    dedup_key TEXT NOT NULL,
    operation_key TEXT NOT NULL,
    profile_id TEXT NOT NULL,
    profile_version INTEGER NOT NULL CHECK (profile_version > 0),
    attempt INTEGER NOT NULL DEFAULT 1 CHECK (attempt > 0),
    run_id UUID REFERENCES agent_run(id) ON DELETE SET NULL,
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'run_created', 'job_created', 'blocked')),
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, dedup_key),
    UNIQUE (operation_key)
);

CREATE INDEX managed_job_intent_due_idx
    ON managed_job_intent (state, updated_at, id);

--rollback DROP INDEX managed_job_intent_due_idx;
--rollback DROP TABLE managed_job_intent;
