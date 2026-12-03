--liquibase formatted sql

--changeset ai-author:0200-validation-execution
CREATE TABLE validation_execution_quota (
    principal_id TEXT PRIMARY KEY CHECK (octet_length(principal_id) BETWEEN 1 AND 255),
    active_count INT NOT NULL DEFAULT 0 CHECK (active_count >= 0),
    max_active INT NOT NULL CHECK (max_active > 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE validation_execution (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    subject TEXT NOT NULL CHECK (octet_length(subject) BETWEEN 1 AND 255),
    agent_run_id UUID,
    implementation_sha TEXT NOT NULL CHECK (implementation_sha ~ '^[0-9A-Fa-f]{40}([0-9A-Fa-f]{24})?$'),
    manifest JSONB NOT NULL CHECK (jsonb_typeof(manifest) = 'object'),
    manifest_sha256 TEXT NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    idempotency_key TEXT NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 200),
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'preparing', 'running', 'cancelling', 'succeeded', 'failed', 'cancelled', 'timed_out')),
    stage TEXT NOT NULL DEFAULT 'queued' CHECK (stage IN ('queued', 'checkout', 'service_preflight', 'running', 'terminal')),
    current_task_id TEXT,
    runner TEXT NOT NULL DEFAULT 'local' CHECK (runner IN ('local', 'jenkins')),
    job_name TEXT,
    job_uid UUID,
    diagnostics TEXT NOT NULL DEFAULT '' CHECK (octet_length(diagnostics) <= 1048576),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deadline_at TIMESTAMPTZ,
    started_at TIMESTAMPTZ,
    finished_at TIMESTAMPTZ,
    UNIQUE (repo_id, subject, idempotency_key)
);

CREATE INDEX validation_execution_principal_active_idx
    ON validation_execution (subject, created_at)
    WHERE status IN ('queued', 'preparing', 'running', 'cancelling');

CREATE INDEX validation_execution_repo_created_idx
    ON validation_execution (repo_id, created_at DESC, id DESC);

--rollback DROP INDEX validation_execution_repo_created_idx;
--rollback DROP INDEX validation_execution_principal_active_idx;
--rollback DROP TABLE validation_execution;
--rollback DROP TABLE validation_execution_quota;
