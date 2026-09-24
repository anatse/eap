--liquibase formatted sql

-- mvp-ai-programming-path 4.3: durable evidence for an architecture-driven
-- Dev deployment.  The desired input is immutable; actual_versions is filled
-- only from the deployment adapter's observation of the external job.
--changeset ai-author:0131-dev-verification-session
CREATE TABLE dev_verification_session (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    execution_plan_id UUID NOT NULL REFERENCES spec_execution_plan(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    environment TEXT NOT NULL,
    lease_id UUID NOT NULL REFERENCES environment_verification_lease(id) ON DELETE RESTRICT,
    operation_id TEXT NOT NULL,
    desired_parameters JSONB NOT NULL,
    desired_versions JSONB NOT NULL,
    actual_versions JSONB,
    status TEXT NOT NULL CHECK (status IN ('queued', 'submitted', 'running', 'succeeded', 'failed', 'unknown', 'contaminated')),
    external_job_id TEXT,
    evidence JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, operation_id)
);

CREATE INDEX dev_verification_session_plan_idx ON dev_verification_session (execution_plan_id, created_at DESC);
CREATE INDEX dev_verification_session_repo_idx ON dev_verification_session (repo_id, created_at DESC);

--rollback DROP INDEX dev_verification_session_repo_idx;
--rollback DROP INDEX dev_verification_session_plan_idx;
--rollback DROP TABLE dev_verification_session;
