--liquibase formatted sql

--changeset ai-author:0282-pslc-attempt-run
ALTER TABLE pslc_workflow_attempt
    ADD COLUMN agent_run_id UUID UNIQUE REFERENCES agent_run(id) ON DELETE RESTRICT;
CREATE INDEX pslc_workflow_attempt_request_idx ON pslc_workflow_attempt (request_id);

--rollback DROP INDEX pslc_workflow_attempt_request_idx;
--rollback ALTER TABLE pslc_workflow_attempt DROP COLUMN agent_run_id;
