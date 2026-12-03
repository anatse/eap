-- Pilot Track PT-2/PT-6: a child Agent Run grant is bound to the exact
-- execution that caused it to be minted. This is an audit and authorization
-- anchor in addition to the existing repository/path/tool attenuation.
--liquibase formatted sql

--changeset ai-author:0088-agent-run-grant-binding
ALTER TABLE personal_access_token
    ADD COLUMN agent_run_id UUID NULL REFERENCES agent_run(id) ON DELETE SET NULL;

CREATE INDEX personal_access_token_agent_run_idx
    ON personal_access_token (agent_run_id)
    WHERE agent_run_id IS NOT NULL;

--rollback DROP INDEX personal_access_token_agent_run_idx;
--rollback ALTER TABLE personal_access_token DROP COLUMN agent_run_id;
