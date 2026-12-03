--liquibase formatted sql

-- architecture-driven-dev-verification 2.2: one durable queue per shared
-- environment scope. The active row's fencing_epoch is the adapter token.
-- Waiting rows survive Agent Run loss; only explicit cleanup or deadline
-- expiry changes ownership.
--changeset ai-author:0117-environment-verification-lease
CREATE TABLE environment_verification_lease (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    scope_key TEXT NOT NULL,
    holder_change TEXT NOT NULL,
    holder_run_id UUID REFERENCES agent_run(id) ON DELETE SET NULL,
    fencing_epoch BIGINT NOT NULL CHECK (fencing_epoch >= 0),
    status TEXT NOT NULL CHECK (status IN ('queued', 'active', 'released', 'expired')),
    queued_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    acquired_at TIMESTAMPTZ,
    deadline_at TIMESTAMPTZ NOT NULL,
    released_at TIMESTAMPTZ,
    release_reason TEXT
);

CREATE UNIQUE INDEX environment_verification_active_scope_idx
    ON environment_verification_lease (scope_key) WHERE status = 'active';
CREATE INDEX environment_verification_queue_idx
    ON environment_verification_lease (scope_key, status, queued_at, id);
CREATE INDEX environment_verification_repo_idx
    ON environment_verification_lease (repo_id, queued_at DESC);

--rollback DROP INDEX environment_verification_repo_idx;
--rollback DROP INDEX environment_verification_queue_idx;
--rollback DROP INDEX environment_verification_active_scope_idx;
--rollback DROP TABLE environment_verification_lease;
