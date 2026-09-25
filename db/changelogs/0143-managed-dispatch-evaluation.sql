--liquibase formatted sql

--changeset ai-author:0143-managed-dispatch-evaluation
-- The controller's latest evaluation of an open task: selected a profile, or is waiting and
-- why (`agent-profile-readiness`). One row per task and dispatch key, updated in place, so a
-- person asking "why is this task not running" reads the last decision and not a log.
CREATE TABLE managed_dispatch_evaluation (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    dedup_key TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('selected', 'waiting')),
    explanation JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, task_id, dedup_key)
);

--rollback DROP TABLE managed_dispatch_evaluation;
