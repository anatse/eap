--liquibase formatted sql

--changeset ai-author:0160-managed-chain-process
-- agent-coding-iteration REQ-ACI-020: a chain uses one process definition for all its attempts, the one
-- resolved when its first attempt was reserved. The document itself is kept (not only its slug and
-- version), so a version published or removed later cannot change what the chain walks, and what a
-- chain walked stays readable for the before/after measurement (REQ-ACI-007).
ALTER TABLE managed_job_intent ADD COLUMN IF NOT EXISTS process JSONB
    CHECK (process IS NULL OR (jsonb_typeof(process) = 'object' AND octet_length(process::text) <= 16384));

--rollback ALTER TABLE managed_job_intent DROP COLUMN IF EXISTS process;
