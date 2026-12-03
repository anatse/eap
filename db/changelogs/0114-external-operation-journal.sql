-- REQ-AWC-005: durable intent and reconciliation state for external side effects.
-- An UNKNOWN result is intentional: callers must reconcile with the same operation/dedup key.
--changeset ai-author:0114-external-operation-journal
CREATE TABLE external_operation (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    task_id UUID REFERENCES agent_task(id) ON DELETE SET NULL,
    operation_id TEXT NOT NULL,
    dedup_key TEXT NOT NULL,
    scope TEXT NOT NULL,
    permission TEXT NOT NULL,
    params_digest TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('intent_recorded', 'submitted', 'unknown', 'succeeded', 'failed', 'blocked')),
    external_job_id TEXT,
    provenance TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, operation_id),
    UNIQUE (repo_id, dedup_key)
);
CREATE INDEX external_operation_reconcile_idx ON external_operation (repo_id, dedup_key, status);
--rollback DROP TABLE external_operation;
