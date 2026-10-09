--liquibase formatted sql

--changeset ai-author:0199-conversation-visibility
-- A conversation is private to the person who started it unless that person makes it public (public-dialogs, REQ-DLG-016). The default
-- lives here, in the table, and not only in the code that creates a session: every conversation that already exists, and any row written
-- by a path that does not name the column, is private. The value is one of two words, never empty.
ALTER TABLE conversation_session
    ADD COLUMN visibility TEXT NOT NULL DEFAULT 'private' CHECK (visibility IN ('private', 'public'));

--rollback ALTER TABLE conversation_session DROP COLUMN visibility;
