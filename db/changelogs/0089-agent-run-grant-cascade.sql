-- Keep a run-scoped grant from becoming an unbound, reusable PAT if its
-- parent Agent Run is deleted as part of repository cleanup.
--liquibase formatted sql

--changeset ai-author:0089-agent-run-grant-cascade
ALTER TABLE personal_access_token
    DROP CONSTRAINT personal_access_token_agent_run_id_fkey;

ALTER TABLE personal_access_token
    ADD CONSTRAINT personal_access_token_agent_run_id_fkey
    FOREIGN KEY (agent_run_id) REFERENCES agent_run(id) ON DELETE CASCADE;

--rollback ALTER TABLE personal_access_token DROP CONSTRAINT personal_access_token_agent_run_id_fkey;
--rollback ALTER TABLE personal_access_token ADD CONSTRAINT personal_access_token_agent_run_id_fkey FOREIGN KEY (agent_run_id) REFERENCES agent_run(id) ON DELETE SET NULL;
