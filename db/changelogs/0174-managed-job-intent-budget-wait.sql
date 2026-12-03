--liquibase formatted sql

--changeset ai-author:0174-managed-job-intent-budget-wait
-- A rejected managed-run admission is durable work, not a terminal failure.
-- The retry time is the platform's authoritative budget calculation and is
-- deliberately separate from the controller's short ownership lease.
ALTER TABLE managed_job_intent
    ADD COLUMN IF NOT EXISTS budget_retry_at TIMESTAMPTZ;

ALTER TABLE managed_job_intent
    DROP CONSTRAINT IF EXISTS managed_job_intent_state_check;
ALTER TABLE managed_job_intent
    ADD CONSTRAINT managed_job_intent_state_check
    CHECK (state IN ('pending', 'waiting_budget', 'run_created', 'job_created', 'blocked'));

CREATE INDEX IF NOT EXISTS managed_job_intent_budget_wait_due_idx
    ON managed_job_intent (budget_retry_at, updated_at, id)
    WHERE state = 'waiting_budget';

--rollback DROP INDEX IF EXISTS managed_job_intent_budget_wait_due_idx;
--rollback ALTER TABLE managed_job_intent DROP CONSTRAINT IF EXISTS managed_job_intent_state_check;
--rollback ALTER TABLE managed_job_intent ADD CONSTRAINT managed_job_intent_state_check CHECK (state IN ('pending', 'run_created', 'job_created', 'blocked'));
--rollback ALTER TABLE managed_job_intent DROP COLUMN IF EXISTS budget_retry_at;
