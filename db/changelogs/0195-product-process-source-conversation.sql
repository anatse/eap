--liquibase formatted sql

--changeset ai-author:0195-product-process-source-conversation
ALTER TABLE product_process_execution
    ADD COLUMN source_conversation_session_id UUID REFERENCES conversation_session (id);

--rollback ALTER TABLE product_process_execution DROP COLUMN source_conversation_session_id;
