--liquibase formatted sql

--changeset ai-author:0201-validation-dispatch-lease
ALTER TABLE validation_execution
    ADD COLUMN lease_token UUID,
    ADD COLUMN lease_expires_at TIMESTAMPTZ,
    ADD COLUMN kubernetes_job_uid TEXT,
    ADD COLUMN updated_at TIMESTAMPTZ NOT NULL DEFAULT now();

CREATE INDEX validation_execution_dispatch_lease_idx
    ON validation_execution (status, lease_expires_at, created_at)
    WHERE status IN ('queued', 'preparing', 'running', 'cancelling');

--rollback DROP INDEX validation_execution_dispatch_lease_idx;
--rollback ALTER TABLE validation_execution DROP COLUMN updated_at, DROP COLUMN kubernetes_job_uid, DROP COLUMN lease_expires_at, DROP COLUMN lease_token;
