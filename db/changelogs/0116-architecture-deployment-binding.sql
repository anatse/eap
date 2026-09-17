--liquibase formatted sql

-- Architecture-driven Dev verification: the versioned, Git-backed permission
-- boundary for an environment's external deployment action. The binding is
-- scoped to the declaring repository because multiple repositories may name
-- the same project environment with different source files.

--changeset ai-author:0116-architecture-deployment-binding
CREATE TABLE environment_deployment_binding (
    environment_id UUID NOT NULL REFERENCES environment(id) ON DELETE CASCADE,
    declaring_repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    source_ref TEXT NOT NULL,
    binding JSONB NOT NULL,
    PRIMARY KEY (environment_id, declaring_repo_id)
);

CREATE INDEX environment_deployment_binding_repo_idx
    ON environment_deployment_binding (declaring_repo_id);

--rollback DROP TABLE environment_deployment_binding;
