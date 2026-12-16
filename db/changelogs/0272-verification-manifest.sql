--liquibase formatted sql

-- EE-1 task 1.2 (REQ-UVE-001/002): trusted verification evidence is stored as
-- first-class rows bound to the validation execution record, independently of
-- the truncated text log. One manifest per execution (integrity-bound by
-- sha256); one row per (execution, test identity, attempt) — the outcome is a
-- property of the attempt, never part of its key.

--changeset ai-author:0272-verification-manifest
CREATE TABLE verification_manifest (
    execution_id UUID PRIMARY KEY REFERENCES validation_execution(id) ON DELETE CASCADE,
    candidate_sha TEXT NOT NULL CHECK (candidate_sha ~ '^[0-9A-Fa-f]{40}([0-9A-Fa-f]{24})?$'),
    manifest JSONB NOT NULL CHECK (jsonb_typeof(manifest) = 'object'),
    manifest_sha256 TEXT NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    completeness BOOLEAN NOT NULL,
    authenticity BOOLEAN NOT NULL,
    provenance BOOLEAN NOT NULL,
    independence_residual TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE verification_result (
    execution_id UUID NOT NULL REFERENCES validation_execution(id) ON DELETE CASCADE,
    identity TEXT NOT NULL CHECK (octet_length(identity) BETWEEN 1 AND 500),
    attempt INT NOT NULL CHECK (attempt > 0),
    package TEXT NOT NULL,
    target TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('passed', 'failed', 'ignored')),
    duration_ms BIGINT,
    manifest_sha256 TEXT NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (execution_id, identity, attempt)
);

CREATE INDEX verification_result_execution_idx ON verification_result (execution_id);

--rollback DROP INDEX verification_result_execution_idx;
--rollback DROP TABLE verification_result;
--rollback DROP TABLE verification_manifest;
