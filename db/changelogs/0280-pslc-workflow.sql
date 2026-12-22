--liquibase formatted sql

-- PSLC task 1.2: pinned regulation versions, fixed-route instances with saved
-- step, attempts linked to request and execution project, access and freshness.
--changeset ai-author:0280-pslc-workflow
CREATE TABLE pslc_regulation (
    id UUID PRIMARY KEY,
    regulation_key TEXT NOT NULL,
    version BIGINT NOT NULL,
    service TEXT NOT NULL,
    owner TEXT NOT NULL,
    environment TEXT NOT NULL,
    context_snapshot TEXT NOT NULL,
    success_criteria JSONB NOT NULL,
    limits JSONB NOT NULL,
    steps JSONB NOT NULL,
    published_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (regulation_key, version)
);

CREATE TABLE pslc_workflow_instance (
    id UUID PRIMARY KEY,
    request_id UUID NOT NULL,
    regulation_key TEXT NOT NULL,
    regulation_version_id UUID NOT NULL REFERENCES pslc_regulation(id),
    regulation_version BIGINT NOT NULL,
    service TEXT NOT NULL,
    owner TEXT NOT NULL,
    environment TEXT NOT NULL,
    context_snapshot TEXT NOT NULL,
    context_expires_at TIMESTAMPTZ NOT NULL,
    success_criteria JSONB NOT NULL,
    limits JSONB NOT NULL,
    steps JSONB NOT NULL,
    execution_project_id UUID NOT NULL,
    current_step TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'running',
    blocked_reason TEXT,
    revision BIGINT NOT NULL DEFAULT 1,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE pslc_workflow_attempt (
    id UUID PRIMARY KEY,
    instance_id UUID NOT NULL REFERENCES pslc_workflow_instance(id),
    request_id UUID NOT NULL,
    execution_project_id UUID NOT NULL,
    step TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE pslc_environment_access (
    environment TEXT PRIMARY KEY,
    allowed BOOLEAN NOT NULL,
    valid_until TIMESTAMPTZ NOT NULL
);

--rollback DROP TABLE pslc_environment_access;
--rollback DROP TABLE pslc_workflow_attempt;
--rollback DROP TABLE pslc_workflow_instance;
--rollback DROP TABLE pslc_regulation;
