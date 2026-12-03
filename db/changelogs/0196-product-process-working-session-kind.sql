--liquibase formatted sql

--changeset ai-author:0196-product-process-working-session-kind
ALTER TABLE product_process_execution
    ADD COLUMN working_session_prepared BOOLEAN NOT NULL DEFAULT false;

UPDATE product_process_execution
   SET working_session_prepared = true
 WHERE conversation_session_id IS NOT NULL;

--rollback ALTER TABLE product_process_execution DROP COLUMN working_session_prepared;
