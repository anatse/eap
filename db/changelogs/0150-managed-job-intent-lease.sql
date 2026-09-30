--liquibase formatted sql

--changeset ai-author:0150-managed-job-intent-lease
ALTER TABLE managed_job_intent
    ADD COLUMN lease_owner UUID,
    ADD COLUMN lease_expires_at TIMESTAMPTZ;

CREATE INDEX managed_job_intent_lease_due_idx
    ON managed_job_intent (lease_expires_at, updated_at, id)
    WHERE state IN ('pending', 'run_created', 'job_created');

--rollback DROP INDEX managed_job_intent_lease_due_idx;
--rollback ALTER TABLE managed_job_intent DROP COLUMN lease_expires_at, DROP COLUMN lease_owner;
