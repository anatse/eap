--liquibase formatted sql

--changeset ai-author:0283-pslc-attempt-value
ALTER TABLE pslc_workflow_attempt ADD COLUMN proposed_value BIGINT CHECK (proposed_value > 0);

--rollback ALTER TABLE pslc_workflow_attempt DROP COLUMN proposed_value;
