--liquibase formatted sql

-- EE-1 task 2.1 (REQ-UVE-003/004/007): build identity and verification
-- workload identity as first-class durable rows. The workload intent is the
-- physical execution key: candidate + sorted test identities + execution
-- configuration. Scenario identity is deliberately NOT part of any key or
-- column: two scenarios sharing one binding share one intent. Reservation of
-- individual test identities is atomic and durable (PRIMARY KEY across
-- (identity, execution config)), survives controller restarts, and its
-- states feed reconciliation and fencing (REQ-UVE-007).

--changeset ai-author:0273-verification-workload-intent
CREATE TABLE verification_build_identity (
    identity_hash TEXT NOT NULL PRIMARY KEY CHECK (identity_hash ~ '^[0-9a-f]{64}$'),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    candidate_sha TEXT NOT NULL CHECK (candidate_sha ~ '^[0-9A-Fa-f]{40}([0-9A-Fa-f]{24})?$'),
    details JSONB NOT NULL CHECK (jsonb_typeof(details) = 'object'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE verification_workload_intent (
    workload_hash TEXT NOT NULL PRIMARY KEY CHECK (workload_hash ~ '^[0-9a-f]{64}$'),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    candidate_sha TEXT NOT NULL CHECK (candidate_sha ~ '^[0-9A-Fa-f]{40}([0-9A-Fa-f]{24})?$'),
    test_identities JSONB NOT NULL CHECK (jsonb_typeof(test_identities) = 'array'),
    execution_config JSONB NOT NULL CHECK (jsonb_typeof(execution_config) = 'object'),
    execution_config_hash TEXT NOT NULL CHECK (execution_config_hash ~ '^[0-9a-f]{64}$'),
    build_identity_hash TEXT NOT NULL CHECK (build_identity_hash ~ '^[0-9a-f]{64}$'),
    state TEXT NOT NULL DEFAULT 'planned' CHECK (state IN ('planned', 'queued', 'running', 'succeeded', 'failed', 'cancelled', 'timed_out', 'lost', 'unknown')),
    attempt INTEGER NOT NULL DEFAULT 1 CHECK (attempt > 0),
    owner TEXT,
    lease_expires_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX verification_workload_intent_state_idx
    ON verification_workload_intent (state, updated_at);

CREATE TABLE verification_identity_reservation (
    identity TEXT NOT NULL CHECK (octet_length(identity) BETWEEN 1 AND 500),
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    workload_hash TEXT NOT NULL REFERENCES verification_workload_intent(workload_hash) ON DELETE CASCADE,
    state TEXT NOT NULL DEFAULT 'reserved' CHECK (state IN ('reserved', 'executed', 'released')),
    lease_expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (identity, config_hash)
);

--rollback DROP TABLE verification_identity_reservation;
--rollback DROP INDEX verification_workload_intent_state_idx;
--rollback DROP TABLE verification_workload_intent;
--rollback DROP TABLE verification_build_identity;
