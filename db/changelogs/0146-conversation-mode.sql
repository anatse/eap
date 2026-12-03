--liquibase formatted sql

--changeset ai-author:0146-conversation-mode
-- A conversation is either an exploration (questions about the repository, answered by an
-- explorer) or an intent (a dialogue that says what to build, from which an agent writes a
-- proposal). The kind is chosen when it is created and does not change: the two used to share one
-- page, and answers of the one were read as results of the other.
ALTER TABLE conversation_session
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'explore' CHECK (mode IN ('explore', 'intent'));

-- Conversations that already work as intents: a proposal was asked for, or a version was named.
UPDATE conversation_session SET mode = 'intent'
 WHERE intent_sha IS NOT NULL
    OR id IN (SELECT session_id FROM conversation_proposal_request);

--rollback ALTER TABLE conversation_session DROP COLUMN mode;
