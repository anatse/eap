--liquibase formatted sql

-- agent-profiles-and-access task 2.4: pin the model credential purpose to the
-- exact managed deployment selected when the run was created. Values remain
-- exclusively in SecretStore; these fields are opaque names and versions.

--changeset ai-author:0145-agent-run-model-credential-binding
ALTER TABLE agent_run
    ADD COLUMN deployment_id TEXT,
    ADD COLUMN deployment_version INTEGER,
    ADD COLUMN model_secret_store TEXT,
    ADD COLUMN model_secret_name TEXT,
    ADD COLUMN model_secret_version INTEGER,
    ADD CONSTRAINT agent_run_deployment_binding_check CHECK (
        (deployment_id IS NULL AND deployment_version IS NULL AND model_secret_store IS NULL AND model_secret_name IS NULL AND model_secret_version IS NULL)
        OR
        (deployment_id IS NOT NULL AND deployment_id <> '' AND deployment_version IS NOT NULL AND deployment_version > 0
            AND model_secret_store IS NOT NULL AND model_secret_store <> ''
            AND model_secret_name IS NOT NULL AND model_secret_name <> '')
    );

CREATE INDEX agent_run_deployment_idx ON agent_run (deployment_id, deployment_version, created_at DESC)
    WHERE deployment_id IS NOT NULL;

--rollback DROP INDEX agent_run_deployment_idx;
--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_deployment_binding_check, DROP COLUMN model_secret_version, DROP COLUMN model_secret_name, DROP COLUMN model_secret_store, DROP COLUMN deployment_version, DROP COLUMN deployment_id;
