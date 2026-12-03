-- Pilot Track PT-2: the run's grant is a real PAT row, not an untyped UUID.
-- Deleting a credential must not make the historical run disappear.
--liquibase formatted sql
--changeset ai-author:0081-agent-run-grant-fk
ALTER TABLE agent_run
    ADD CONSTRAINT agent_run_grant_fk
    FOREIGN KEY (grant_id) REFERENCES personal_access_token(id) ON DELETE SET NULL;

--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_grant_fk;
