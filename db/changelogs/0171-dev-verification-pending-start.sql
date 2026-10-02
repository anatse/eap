--liquibase formatted sql

-- mvp-ai-programming-path 4.3: a Dev verification start that finds the lease held waits as a queued
-- lease; this keeps the request with it so that promoting the lease can run it.
--changeset ai-author:0171-dev-verification-pending-start
CREATE TABLE dev_verification_pending_start (
    lease_id UUID PRIMARY KEY REFERENCES environment_verification_lease(id) ON DELETE CASCADE,
    execution_plan_id UUID NOT NULL REFERENCES spec_execution_plan(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    environment TEXT NOT NULL,
    parameters JSONB NOT NULL,
    task_id UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE dev_verification_pending_start;
