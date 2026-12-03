--liquibase formatted sql

--changeset ai-author:0159-managed-job-intent-lease
-- Leases for managed intents across controller replicas. First committed as an unregistered
-- 0150-managed-job-intent-lease.sql (a number already taken): tests applied it, `migrate.sh`
-- never did. `IF NOT EXISTS` keeps it safe on a database where it was applied by hand.
ALTER TABLE managed_job_intent
    ADD COLUMN IF NOT EXISTS lease_owner UUID,
    ADD COLUMN IF NOT EXISTS lease_expires_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS managed_job_intent_lease_due_idx
    ON managed_job_intent (lease_expires_at, updated_at, id)
    WHERE state IN ('pending', 'run_created', 'job_created');

--rollback DROP INDEX managed_job_intent_lease_due_idx;
--rollback ALTER TABLE managed_job_intent DROP COLUMN lease_expires_at, DROP COLUMN lease_owner;
