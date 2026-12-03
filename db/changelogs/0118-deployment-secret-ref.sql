--liquibase formatted sql

-- architecture-driven-dev-verification 2.4: durable repository-scoped mapping
-- from logical integration secret refs to opaque SecretStore identifiers.
--changeset ai-author:0118-deployment-secret-ref
CREATE TABLE deployment_secret_ref (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    secret_id UUID NOT NULL REFERENCES secret(id) ON DELETE RESTRICT,
    version BIGINT NOT NULL DEFAULT 1 CHECK (version > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, name)
);

CREATE INDEX deployment_secret_ref_repo_idx ON deployment_secret_ref (repo_id, name);

--rollback DROP INDEX deployment_secret_ref_repo_idx;
--rollback DROP TABLE deployment_secret_ref;
