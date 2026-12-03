--liquibase formatted sql

-- Agent Coding Iteration 3.2: terminal retries stop being due once reconciled.
-- Preserve the retry ledger and task state; "finished" means the terminal run
-- was observed and no further retry is applicable.

--changeset ai-author:0148-managed-job-retry-finished
ALTER TABLE managed_job_retry
    DROP CONSTRAINT managed_job_retry_state_check;

ALTER TABLE managed_job_retry
    ADD CONSTRAINT managed_job_retry_state_check
    CHECK (state IN ('reserved', 'run_created', 'job_created', 'blocked', 'exhausted', 'finished'));

--rollback ALTER TABLE managed_job_retry DROP CONSTRAINT managed_job_retry_state_check;
--rollback ALTER TABLE managed_job_retry ADD CONSTRAINT managed_job_retry_state_check CHECK (state IN ('reserved', 'run_created', 'job_created', 'blocked', 'exhausted'));
