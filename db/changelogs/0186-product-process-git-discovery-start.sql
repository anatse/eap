--liquibase formatted sql

--changeset ai-author:0186-product-process-git-discovery-start
ALTER TABLE conversation_session ADD COLUMN client_key TEXT;
CREATE UNIQUE INDEX conversation_session_client_key_unique
    ON conversation_session (repo_id, subject, client_key) WHERE client_key IS NOT NULL;

ALTER TABLE product_process_execution
    ADD COLUMN conversation_session_id UUID REFERENCES conversation_session (id),
    ADD COLUMN git_source_sha TEXT,
    ADD COLUMN git_change_slug TEXT,
    ADD COLUMN explore_task_id UUID,
    ADD COLUMN launch_instruction TEXT;
CREATE UNIQUE INDEX product_process_execution_working_session_unique
    ON product_process_execution (conversation_session_id) WHERE conversation_session_id IS NOT NULL;

--rollback DROP INDEX product_process_execution_working_session_unique;
--rollback ALTER TABLE product_process_execution DROP COLUMN launch_instruction;
--rollback ALTER TABLE product_process_execution DROP COLUMN explore_task_id;
--rollback ALTER TABLE product_process_execution DROP COLUMN git_change_slug;
--rollback ALTER TABLE product_process_execution DROP COLUMN git_source_sha;
--rollback ALTER TABLE product_process_execution DROP COLUMN conversation_session_id;
--rollback DROP INDEX conversation_session_client_key_unique;
--rollback ALTER TABLE conversation_session DROP COLUMN client_key;
