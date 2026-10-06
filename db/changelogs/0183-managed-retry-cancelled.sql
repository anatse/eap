--liquibase formatted sql

--changeset ai-author:0183-managed-retry-cancelled
-- model-limit-continuation 4.2 (REQ-ACI-029): cancel_task moves the retries the chain still holds for the task to
-- 'cancelled', so the controller's due list never returns them and no Job is created for them.
ALTER TABLE managed_job_retry DROP CONSTRAINT managed_job_retry_state_check;

ALTER TABLE managed_job_retry
    ADD CONSTRAINT managed_job_retry_state_check
    CHECK (state IN ('reserved', 'run_created', 'job_created', 'blocked', 'exhausted', 'finished', 'cancelled'));

--rollback UPDATE managed_job_retry SET state = 'exhausted' WHERE state = 'cancelled';
--rollback ALTER TABLE managed_job_retry DROP CONSTRAINT managed_job_retry_state_check;
--rollback ALTER TABLE managed_job_retry ADD CONSTRAINT managed_job_retry_state_check CHECK (state IN ('reserved', 'run_created', 'job_created', 'blocked', 'exhausted', 'finished'));
