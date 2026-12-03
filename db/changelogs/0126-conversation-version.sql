--liquibase formatted sql
--changeset ai-author:0126-conversation-version

ALTER TABLE conversation_session
    ADD COLUMN intent_sha TEXT,
    ADD COLUMN spec_sha TEXT;

--rollback ALTER TABLE conversation_session DROP COLUMN spec_sha;
--rollback ALTER TABLE conversation_session DROP COLUMN intent_sha;
